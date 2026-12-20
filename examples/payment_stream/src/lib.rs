//! A continuous salary and payment streaming protocol in the style of Sablier.
//!
//! A sender deposits a token amount into a stream that accrues linearly per
//! second to a recipient. The recipient can withdraw whatever has accrued so
//! far, in one or many partial withdrawals, and can hand the stream's future
//! claim to another address. The sender can cancel an active stream at any
//! moment: the recipient keeps everything accrued up to the cancellation
//! timestamp (withdrawable later) and the sender is refunded the unvested
//! remainder.
//!
//! Two properties hold by construction and are exercised by the test suite:
//!
//! * Accrual is `deposit * elapsed / duration`, rounded down and clamped to
//!   `0..=deposit`, so a withdrawal can never pay more than the schedule
//!   earned.
//! * A cancellation freezes accrual and refunds `deposit - accrued`. After the
//!   recipient withdraws everything accrued, `withdrawn + refunded == deposit`
//!   for any cancellation timestamp.
//!
//! Amounts are in the stream token's smallest unit and timestamps are unix
//! seconds read from the ledger.
#![no_std]
#![allow(deprecated)]

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, token, Address, Env,
};

/// Why a stream call was refused.
#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum StreamError {
    /// A zero or negative deposit, or a claim that is not positive.
    InvalidAmount = 1,
    /// A stream duration of zero seconds.
    InvalidDuration = 2,
    /// Arithmetic outside the supported range.
    Overflow = 3,
    /// No stream exists under the id.
    StreamNotFound = 4,
    /// The caller is not the stream's sender.
    NotSender = 5,
    /// The caller is not the stream's recipient.
    NotRecipient = 6,
    /// The stream was already cancelled.
    AlreadyCanceled = 7,
    /// Nothing has accrued since the last withdrawal.
    NothingToWithdraw = 8,
}

/// A token stream accruing linearly from `start_time` to `end_time`.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stream {
    pub id: u64,
    pub sender: Address,
    pub recipient: Address,
    pub token: Address,
    /// The amount deposited at creation, which the stream pays out in full
    /// over its duration unless cancelled.
    pub deposit: i128,
    /// What the recipient has withdrawn so far.
    pub withdrawn: i128,
    /// The timestamp accrual starts at.
    pub start_time: u64,
    /// The timestamp the full deposit has accrued at.
    pub end_time: u64,
    /// Whether the sender cancelled the stream.
    pub canceled: bool,
    /// The timestamp of the cancellation, or `0` while the stream is active.
    pub canceled_at: u64,
}

impl Stream {
    /// Accrual observed at `timestamp`, in token units.
    ///
    /// Once the stream is cancelled, time stops at `canceled_at`, so no
    /// further value accrues however far the ledger advances. `None` when the
    /// multiplication would overflow.
    pub fn accrued_at(&self, timestamp: u64) -> Option<i128> {
        let effective = if self.canceled {
            timestamp.min(self.canceled_at)
        } else {
            timestamp
        };
        linear_accrual(self.deposit, self.start_time, self.end_time, effective)
    }

    /// What the recipient could withdraw at `timestamp`, in token units.
    pub fn withdrawable_at(&self, timestamp: u64) -> Option<i128> {
        let accrued = self.accrued_at(timestamp)?;
        Some(accrued.saturating_sub(self.withdrawn).max(0))
    }
}

/// Linear accrual of `deposit` over `start_time..end_time`, observed at
/// `timestamp`.
///
/// The result is `deposit * elapsed / duration`, rounded down and clamped to
/// `0..=deposit`: nothing accrues at or before the start, the whole deposit
/// has accrued at or after the end. `None` when the multiplication would
/// overflow, so callers can map it to an error instead of wrapping.
pub fn linear_accrual(
    deposit: i128,
    start_time: u64,
    end_time: u64,
    timestamp: u64,
) -> Option<i128> {
    if deposit <= 0 || end_time <= start_time {
        return Some(0);
    }
    if timestamp <= start_time {
        return Some(0);
    }
    if timestamp >= end_time {
        return Some(deposit);
    }
    let elapsed = (timestamp - start_time) as i128;
    let duration = (end_time - start_time) as i128;
    deposit.checked_mul(elapsed)?.checked_div(duration)
}

/// Instance counters and the per-stream persistent key.
#[contracttype]
enum StreamKey {
    StreamCount,
    TotalDeposited,
    TotalWithdrawn,
    TotalRefunded,
    Stream(u64),
}

/// A continuous payment streaming contract.
#[contract]
pub struct PaymentStream;

#[contractimpl]
impl PaymentStream {
    /// Create a stream that pays `amount` of `token` from `sender` to
    /// `recipient` over `duration` seconds, starting now.
    ///
    /// The deposit moves into the contract at creation, so the stream is
    /// fully funded before it accrues a single unit.
    pub fn create_stream(
        env: Env,
        sender: Address,
        recipient: Address,
        token: Address,
        amount: i128,
        duration: u64,
    ) -> Result<Stream, StreamError> {
        sender.require_auth();
        if amount <= 0 {
            return Err(StreamError::InvalidAmount);
        }
        if duration == 0 {
            return Err(StreamError::InvalidDuration);
        }
        let start_time = env.ledger().timestamp();
        let end_time = start_time
            .checked_add(duration)
            .ok_or(StreamError::Overflow)?;

        token::Client::new(&env, &token).transfer(&sender, env.current_contract_address(), &amount);

        let id = next_id(&env)?;
        let stream = Stream {
            id,
            sender: sender.clone(),
            recipient: recipient.clone(),
            token,
            deposit: amount,
            withdrawn: 0,
            start_time,
            end_time,
            canceled: false,
            canceled_at: 0,
        };
        env.storage()
            .persistent()
            .set(&StreamKey::Stream(id), &stream);
        adjust(&env, StreamKey::TotalDeposited, amount)?;

        env.events().publish(
            (symbol_short!("create"), sender, recipient),
            (id, amount, end_time),
        );
        Ok(stream)
    }

    /// Withdraw everything accrued so far to `recipient`.
    ///
    /// Only the stream's current recipient may call, and only when something
    /// new has accrued since the previous withdrawal.
    pub fn withdraw(env: Env, recipient: Address, stream_id: u64) -> Result<i128, StreamError> {
        recipient.require_auth();
        let mut stream = load_stream(&env, stream_id)?;
        if stream.recipient != recipient {
            return Err(StreamError::NotRecipient);
        }

        let accrued = stream
            .accrued_at(env.ledger().timestamp())
            .ok_or(StreamError::Overflow)?;
        let amount = accrued
            .checked_sub(stream.withdrawn)
            .ok_or(StreamError::Overflow)?;
        if amount <= 0 {
            return Err(StreamError::NothingToWithdraw);
        }

        stream.withdrawn = accrued;
        env.storage()
            .persistent()
            .set(&StreamKey::Stream(stream_id), &stream);
        adjust(&env, StreamKey::TotalWithdrawn, amount)?;
        token::Client::new(&env, &stream.token).transfer(
            &env.current_contract_address(),
            &recipient,
            &amount,
        );

        env.events()
            .publish((symbol_short!("withdraw"), recipient), (stream_id, amount));
        Ok(amount)
    }

    /// Cancel the stream and refund the unvested remainder to `sender`.
    ///
    /// Accrual freezes at the current timestamp: the recipient keeps
    /// `deposit - refund` and can withdraw it later, and the sender receives
    /// `refund = deposit - accrued`. Cancelling once fully vested refunds
    /// nothing. Only the stream's sender may cancel, and only once.
    pub fn cancel(env: Env, sender: Address, stream_id: u64) -> Result<i128, StreamError> {
        sender.require_auth();
        let mut stream = load_stream(&env, stream_id)?;
        if stream.sender != sender {
            return Err(StreamError::NotSender);
        }
        if stream.canceled {
            return Err(StreamError::AlreadyCanceled);
        }

        let now = env.ledger().timestamp();
        let accrued = linear_accrual(stream.deposit, stream.start_time, stream.end_time, now)
            .ok_or(StreamError::Overflow)?;
        let refund = stream
            .deposit
            .checked_sub(accrued)
            .ok_or(StreamError::Overflow)?;

        stream.canceled = true;
        stream.canceled_at = now;
        env.storage()
            .persistent()
            .set(&StreamKey::Stream(stream_id), &stream);

        if refund > 0 {
            adjust(&env, StreamKey::TotalRefunded, refund)?;
            token::Client::new(&env, &stream.token).transfer(
                &env.current_contract_address(),
                &sender,
                &refund,
            );
        }

        env.events()
            .publish((symbol_short!("cancel"), sender), (stream_id, refund));
        Ok(refund)
    }

    /// Hand the stream's remaining claim to `new_recipient`.
    ///
    /// Only the current recipient may retarget a stream. Accrual is unchanged;
    /// every later withdrawal pays the new recipient.
    pub fn transfer_recipient(
        env: Env,
        recipient: Address,
        stream_id: u64,
        new_recipient: Address,
    ) -> Result<Stream, StreamError> {
        recipient.require_auth();
        let mut stream = load_stream(&env, stream_id)?;
        if stream.recipient != recipient {
            return Err(StreamError::NotRecipient);
        }

        stream.recipient = new_recipient.clone();
        env.storage()
            .persistent()
            .set(&StreamKey::Stream(stream_id), &stream);

        env.events().publish(
            (symbol_short!("retarget"), recipient),
            (stream_id, new_recipient),
        );
        Ok(stream)
    }

    /// A stream by id.
    pub fn stream(env: Env, stream_id: u64) -> Result<Stream, StreamError> {
        load_stream(&env, stream_id)
    }

    /// Everything accrued by `stream_id` at the current ledger timestamp.
    pub fn accrued(env: Env, stream_id: u64) -> Result<i128, StreamError> {
        let stream = load_stream(&env, stream_id)?;
        stream
            .accrued_at(env.ledger().timestamp())
            .ok_or(StreamError::Overflow)
    }

    /// What `stream_id`'s recipient could withdraw right now.
    pub fn withdrawable(env: Env, stream_id: u64) -> Result<i128, StreamError> {
        let stream = load_stream(&env, stream_id)?;
        stream
            .withdrawable_at(env.ledger().timestamp())
            .ok_or(StreamError::Overflow)
    }

    /// Number of streams created so far.
    pub fn stream_count(env: Env) -> u64 {
        env.storage()
            .instance()
            .get(&StreamKey::StreamCount)
            .unwrap_or(0)
    }

    /// Token units deposited across every stream's life.
    pub fn total_deposited(env: Env) -> i128 {
        total(&env, &StreamKey::TotalDeposited)
    }

    /// Token units withdrawn by recipients across every stream's life.
    pub fn total_withdrawn(env: Env) -> i128 {
        total(&env, &StreamKey::TotalWithdrawn)
    }

    /// Token units refunded to senders by cancellation.
    pub fn total_refunded(env: Env) -> i128 {
        total(&env, &StreamKey::TotalRefunded)
    }
}

fn load_stream(env: &Env, stream_id: u64) -> Result<Stream, StreamError> {
    env.storage()
        .persistent()
        .get(&StreamKey::Stream(stream_id))
        .ok_or(StreamError::StreamNotFound)
}

fn total(env: &Env, key: &StreamKey) -> i128 {
    env.storage().instance().get(key).unwrap_or(0)
}

fn adjust(env: &Env, key: StreamKey, delta: i128) -> Result<(), StreamError> {
    let next = total(env, &key)
        .checked_add(delta)
        .ok_or(StreamError::Overflow)?;
    env.storage().instance().set(&key, &next);
    Ok(())
}

fn next_id(env: &Env) -> Result<u64, StreamError> {
    let next = env
        .storage()
        .instance()
        .get::<_, u64>(&StreamKey::StreamCount)
        .unwrap_or(0)
        .checked_add(1)
        .ok_or(StreamError::Overflow)?;
    env.storage().instance().set(&StreamKey::StreamCount, &next);
    Ok(next)
}
