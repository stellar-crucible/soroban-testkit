//! Procedural macros for [`soroban-testkit-fixtures`]' declarative mock
//! contracts.
//!
//! See [`mock_contract`] in that crate for the user-facing documentation.

use proc_macro::TokenStream;
use quote::{quote, quote_spanned};
use syn::spanned::Spanned;
use syn::{parse_macro_input, FnArg, ImplItem, ItemImpl, Pat, Type};

/// Turns the functions of a `#[contractimpl]` block into dispatchers for the
/// expectations registered by `MockContractBuilder`.
///
/// Apply it directly above `#[contractimpl]`:
///
/// ```ignore
/// #[contract]
/// pub struct RateOracle;
///
/// #[mock_contract]
/// #[contractimpl]
/// impl RateOracle {
///     pub fn get_rate(_env: Env, asset: Address) -> i128 { unimplemented!() }
/// }
/// ```
///
/// The attribute rewrites every function body, so the bodies themselves are
/// never compiled or run; `unimplemented!()` is only a placeholder. It also
/// generates the `MockContractType` implementation the builder registers with.
#[proc_macro_attribute]
pub fn mock_contract(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let mut block = parse_macro_input!(item as ItemImpl);
    let self_ty = block.self_ty.clone();
    let mut errors = Vec::new();

    for item in &mut block.items {
        let ImplItem::Fn(function) = item else {
            continue;
        };
        let name = function.sig.ident.to_string();

        let Some(first) = function.sig.inputs.first() else {
            errors.push(quote_spanned! { function.sig.span() =>
                compile_error!("mock_contract: every mocked function needs an `env: Env` first parameter");
            });
            continue;
        };
        let env_ident = match first {
            FnArg::Typed(pat) => match (&*pat.pat, &*pat.ty) {
                (Pat::Ident(ident), Type::Path(path)) if path.path.is_ident("Env") => {
                    ident.ident.clone()
                }
                (Pat::Ident(ident), Type::Reference(reference)) if matches!(&*reference.elem, Type::Path(path) if path.path.is_ident("Env")) => {
                    ident.ident.clone()
                }
                _ => {
                    errors.push(quote_spanned! { pat.span() =>
                        compile_error!("mock_contract: the first parameter must be `env: Env`");
                    });
                    continue;
                }
            },
            FnArg::Receiver(receiver) => {
                errors.push(quote_spanned! { receiver.span() =>
                    compile_error!("mock_contract: `self` parameters are not supported");
                });
                continue;
            }
        };
        let env_value = quote!(&#env_ident);

        let mut conversions = Vec::new();
        for argument in function.sig.inputs.iter().skip(1) {
            let FnArg::Typed(pat) = argument else {
                continue;
            };
            let Pat::Ident(ident) = &*pat.pat else {
                errors.push(quote_spanned! { pat.span() =>
                    compile_error!("mock_contract: parameters must be plain identifiers");
                });
                continue;
            };
            let ident = &ident.ident;
            conversions.push(quote! {
                soroban_sdk::IntoVal::<soroban_sdk::Env, soroban_sdk::Val>::into_val(
                    &#ident, &#env_ident,
                )
            });
        }

        function.block = syn::parse_quote!({
            let args: &[soroban_sdk::Val] = &[#(#conversions),*];
            ::soroban_testkit_fixtures::mock::dispatch(#env_value, #name, args)
        });
    }

    if !errors.is_empty() {
        let errors = quote! { #(#errors)* };
        return quote! {
            #block
            #errors
        }
        .into();
    }

    quote! {
        #block

        impl ::soroban_testkit_fixtures::mock::MockContractType for #self_ty {
            fn register_mock(env: &soroban_sdk::Env) -> soroban_sdk::Address {
                env.register(#self_ty, ())
            }
        }
    }
    .into()
}

// ---------------------------------------------------------------------------
// #[testkit_fixture(...)]
// ---------------------------------------------------------------------------

use syn::parse::Parser as _;
use syn::punctuated::Punctuated;
use syn::{Expr, ItemFn, Lit, Meta, Token};

#[derive(Debug, Clone, PartialEq, Eq)]
struct FixtureArgs {
    users: usize,
    ledger: u32,
    profile: String,
}

impl Default for FixtureArgs {
    fn default() -> Self {
        Self {
            users: 1,
            ledger: 0,
            profile: "local".to_string(),
        }
    }
}

fn parse_fixture_args(tokens: proc_macro2::TokenStream) -> Result<FixtureArgs, syn::Error> {
    let mut args = FixtureArgs::default();
    let parser = Punctuated::<Meta, Token![,]>::parse_terminated;
    let metas = parser
        .parse2(tokens)
        .map_err(|error| syn::Error::new(error.span(), format!("testkit_fixture: {error}")))?;
    for meta in metas {
        let Meta::NameValue(name_value) = &meta else {
            return Err(syn::Error::new(
                meta.span(),
                "testkit_fixture: expected `key = value` arguments",
            ));
        };
        let key = name_value
            .path
            .get_ident()
            .map(ToString::to_string)
            .unwrap_or_default();
        let Expr::Lit(expr_lit) = &name_value.value else {
            return Err(syn::Error::new(
                name_value.value.span(),
                format!("testkit_fixture: `{key}` must be a literal value"),
            ));
        };
        match key.as_str() {
            "users" => match &expr_lit.lit {
                Lit::Int(int) => {
                    let value: usize = int.base10_parse().map_err(|error| {
                        syn::Error::new(
                            int.span(),
                            format!("testkit_fixture: invalid users: {error}"),
                        )
                    })?;
                    if value == 0 {
                        return Err(syn::Error::new(
                            int.span(),
                            "testkit_fixture: `users` must be at least 1",
                        ));
                    }
                    args.users = value;
                }
                other => {
                    return Err(syn::Error::new(
                        other.span(),
                        "testkit_fixture: `users` must be an integer",
                    ))
                }
            },
            "ledger" => match &expr_lit.lit {
                Lit::Int(int) => {
                    args.ledger = int.base10_parse().map_err(|error| {
                        syn::Error::new(
                            int.span(),
                            format!("testkit_fixture: invalid ledger: {error}"),
                        )
                    })?;
                }
                other => {
                    return Err(syn::Error::new(
                        other.span(),
                        "testkit_fixture: `ledger` must be an integer",
                    ))
                }
            },
            "profile" => match &expr_lit.lit {
                Lit::Str(text) => {
                    let value = text.value();
                    if !matches!(value.as_str(), "local" | "testnet" | "mainnet") {
                        return Err(syn::Error::new(
                            text.span(),
                            format!(
                                "testkit_fixture: unknown profile `{value}`; expected local, testnet or mainnet"
                            ),
                        ));
                    }
                    args.profile = value;
                }
                other => {
                    return Err(syn::Error::new(
                        other.span(),
                        "testkit_fixture: `profile` must be a string",
                    ))
                }
            },
            _ => {
                return Err(syn::Error::new(
                    name_value.path.span(),
                    format!(
                    "testkit_fixture: unknown parameter `{key}`; expected users, ledger or profile"
                ),
                ))
            }
        }
    }
    Ok(args)
}

fn expand_testkit_fixture(
    attr: proc_macro2::TokenStream,
    item: proc_macro2::TokenStream,
) -> proc_macro2::TokenStream {
    let args = match parse_fixture_args(attr) {
        Ok(args) => args,
        Err(error) => return error.to_compile_error(),
    };
    let mut function: ItemFn = match syn::parse2(item) {
        Ok(function) => function,
        Err(error) => return error.to_compile_error(),
    };
    for input in &function.sig.inputs {
        if let FnArg::Typed(pat) = input {
            if let Pat::Ident(ident) = &*pat.pat {
                if ident.ident == "ctx" {
                    return syn::Error::new(
                        ident.ident.span(),
                        "testkit_fixture: do not declare `ctx`; it is injected by the macro",
                    )
                    .to_compile_error();
                }
            }
        }
    }
    let users = args.users;
    let ledger = args.ledger;
    let profile = match args.profile.as_str() {
        "testnet" => quote! { ::soroban_testkit_fixtures::NetworkProfile::Testnet },
        "mainnet" => quote! { ::soroban_testkit_fixtures::NetworkProfile::Mainnet },
        _ => quote! { ::soroban_testkit_fixtures::NetworkProfile::Local },
    };
    let body = &function.block;
    function.block = syn::parse_quote!({
        let mut ctx = ::soroban_testkit_fixtures::TestContextBuilder::new()
            .with_users(#users)
            .with_network_profile(#profile)
            .build();
        ctx.advance_ledger(#ledger);
        #body
    });
    let has_test = function
        .attrs
        .iter()
        .any(|attr| attr.path().is_ident("test"));
    if !has_test {
        function.attrs.push(syn::parse_quote!(#[test]));
    }
    quote! { #function }
}

/// Injects a configured `ctx: TestContext` into a test function.
///
/// ```ignore
/// #[testkit_fixture(users = 4, ledger = 1000, profile = "testnet")]
/// fn funds_four_users() {
///     assert_eq!(ctx.users.len(), 4);
/// }
/// ```
#[proc_macro_attribute]
pub fn testkit_fixture(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand_testkit_fixture(attr.into(), item.into()).into()
}

#[cfg(test)]
mod testkit_fixture_tests {
    use super::*;
    use quote::quote;

    #[test]
    fn parses_defaults_and_parameterized_arguments() {
        let defaults = parse_fixture_args(quote! {}).unwrap();
        assert_eq!(defaults, FixtureArgs::default());
        let parsed =
            parse_fixture_args(quote! { users = 4, ledger = 1000, profile = "testnet" }).unwrap();
        assert_eq!(
            parsed,
            FixtureArgs {
                users: 4,
                ledger: 1000,
                profile: "testnet".to_string(),
            }
        );
    }

    #[test]
    fn rejects_unknown_keys_and_invalid_profiles() {
        let unknown = parse_fixture_args(quote! { bogus = 1 }).unwrap_err();
        assert!(unknown.to_string().contains("unknown parameter `bogus`"));
        let profile = parse_fixture_args(quote! { profile = "devnet" }).unwrap_err();
        assert!(profile.to_string().contains("unknown profile `devnet`"));
        let zero_users = parse_fixture_args(quote! { users = 0 }).unwrap_err();
        assert!(zero_users.to_string().contains("at least 1"));
    }

    #[test]
    fn expands_to_a_test_with_configured_context() {
        let expanded = expand_testkit_fixture(
            quote! { users = 4, ledger = 1000, profile = "testnet" },
            quote! { fn my_test() { assert_eq!(ctx.users.len(), 4); } },
        );
        let text = expanded.to_string();
        assert!(text.contains("# [test]"));
        assert!(text.contains("with_users (4usize)"));
        assert!(text.contains("NetworkProfile :: Testnet"));
        assert!(text.contains("advance_ledger (1000u32)"));
        assert!(text.contains("fn my_test ()"));
    }

    #[test]
    fn rejects_declared_ctx_parameter() {
        let expanded = expand_testkit_fixture(quote! {}, quote! { fn bad(ctx: u32) {} });
        assert!(expanded.to_string().contains("do not declare `ctx`"));
    }
}
