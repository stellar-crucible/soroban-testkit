//! Unified HTML, Markdown and SARIF test-suite audit dashboard.
//!
//! [`SuiteAuditDashboard`] collects sections from the core auditors (budget,
//! footprint, TTL, reentrancy, namespace and coverage) into one
//! [`AuditSummary`]. The summary renders a standalone dark-mode HTML dashboard,
//! a GitHub pull-request Markdown summary and a SARIF v2.1.0 JSON report. It
//! also computes an overall health grade and a deterministic exit status from a
//! configurable severity policy.

use std::fmt::Write as _;

use serde_json::{json, Value};

use crate::budget::BudgetSnapshot;
use crate::coverage::CoverageReport;
use crate::footprint::FootprintSnapshot;
use crate::namespace_auditor::NamespaceReport;
use crate::reentrancy::ReentrancyReport;
use crate::ttl::TtlInspector;

/// The auditor that produced an [`AuditSection`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AuditKind {
    Budget,
    Footprint,
    Ttl,
    Reentrancy,
    Namespace,
    Coverage,
    Custom,
}

impl AuditKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            AuditKind::Budget => "budget",
            AuditKind::Footprint => "footprint",
            AuditKind::Ttl => "ttl",
            AuditKind::Reentrancy => "reentrancy",
            AuditKind::Namespace => "namespace",
            AuditKind::Coverage => "coverage",
            AuditKind::Custom => "custom",
        }
    }
}

/// Severity of an [`AuditFinding`], ordered from least to most severe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Info,
    Warning,
    Error,
    Critical,
}

impl Severity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Error => "error",
            Severity::Critical => "critical",
        }
    }

    /// SARIF result level for this severity.
    pub fn sarif_level(&self) -> &'static str {
        match self {
            Severity::Info => "note",
            Severity::Warning => "warning",
            Severity::Error | Severity::Critical => "error",
        }
    }
}

/// One finding reported by an auditor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditFinding {
    pub severity: Severity,
    pub message: String,
}

impl AuditFinding {
    pub fn new(severity: Severity, message: impl Into<String>) -> Self {
        Self {
            severity,
            message: message.into(),
        }
    }
}

/// One named metric reported by an auditor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditMetric {
    pub name: String,
    pub value: String,
}

impl AuditMetric {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
        }
    }
}

/// One auditor's section in the dashboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditSection {
    pub kind: AuditKind,
    pub title: String,
    pub metrics: Vec<AuditMetric>,
    pub findings: Vec<AuditFinding>,
}

impl AuditSection {
    pub fn new(kind: AuditKind, title: impl Into<String>) -> Self {
        Self {
            kind,
            title: title.into(),
            metrics: Vec::new(),
            findings: Vec::new(),
        }
    }

    pub fn metric(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.metrics.push(AuditMetric::new(name, value));
        self
    }

    pub fn finding(mut self, severity: Severity, message: impl Into<String>) -> Self {
        self.findings.push(AuditFinding::new(severity, message));
        self
    }
}

/// Overall health grade of a test-suite audit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AuditGrade {
    A,
    B,
    C,
    D,
    F,
}

impl AuditGrade {
    pub fn as_str(&self) -> &'static str {
        match self {
            AuditGrade::A => "A",
            AuditGrade::B => "B",
            AuditGrade::C => "C",
            AuditGrade::D => "D",
            AuditGrade::F => "F",
        }
    }
}

/// CI exit status derived from a [`SeverityPolicy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditExitStatus {
    Pass,
    Warn,
    Fail,
}

impl AuditExitStatus {
    pub fn exit_code(&self, policy: &SeverityPolicy) -> i32 {
        match self {
            AuditExitStatus::Pass => 0,
            AuditExitStatus::Warn => policy.warning_exit_code,
            AuditExitStatus::Fail => 1,
        }
    }
}

/// Configurable severity thresholds that decide the dashboard exit status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeverityPolicy {
    /// Highest tolerated severity for a passing audit.
    pub warn_at: Severity,
    /// Severity at or above which the audit fails.
    pub fail_at: Severity,
    /// Exit code for a warning-only audit. Defaults to `0`.
    pub warning_exit_code: i32,
}

impl Default for SeverityPolicy {
    fn default() -> Self {
        Self {
            warn_at: Severity::Warning,
            fail_at: Severity::Error,
            warning_exit_code: 0,
        }
    }
}

impl SeverityPolicy {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn warn_at(mut self, severity: Severity) -> Self {
        self.warn_at = severity;
        self
    }

    pub fn fail_at(mut self, severity: Severity) -> Self {
        self.fail_at = severity;
        self
    }

    pub fn warning_exit_code(mut self, code: i32) -> Self {
        self.warning_exit_code = code;
        self
    }

    /// Exit status for `max_severity`, or `None` when there are no findings.
    pub fn status_for(&self, max_severity: Option<Severity>) -> AuditExitStatus {
        match max_severity {
            Some(severity) if severity >= self.fail_at => AuditExitStatus::Fail,
            Some(severity) if severity >= self.warn_at => AuditExitStatus::Warn,
            _ => AuditExitStatus::Pass,
        }
    }
}

/// Aggregated summary of all audit sections that ran.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuditSummary {
    sections: Vec<AuditSection>,
}

impl AuditSummary {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn sections(&self) -> &[AuditSection] {
        &self.sections
    }

    pub fn push_section(&mut self, section: AuditSection) {
        self.sections.push(section);
    }

    pub fn has_section(&self, kind: AuditKind) -> bool {
        self.sections.iter().any(|section| section.kind == kind)
    }

    pub fn findings(&self) -> impl Iterator<Item = (&AuditSection, &AuditFinding)> {
        self.sections.iter().flat_map(|section| {
            section
                .findings
                .iter()
                .map(move |finding| (section, finding))
        })
    }

    pub fn total_findings(&self) -> usize {
        self.findings().count()
    }

    pub fn count_severity(&self, severity: Severity) -> usize {
        self.findings()
            .filter(|(_, finding)| finding.severity == severity)
            .count()
    }

    pub fn max_severity(&self) -> Option<Severity> {
        self.findings().map(|(_, finding)| finding.severity).max()
    }

    /// Deterministic 0-100 health score derived from finding severities.
    pub fn health_score(&self) -> u32 {
        let mut penalty: u32 = 0;
        for (_, finding) in self.findings() {
            penalty += match finding.severity {
                Severity::Info => 0,
                Severity::Warning => 5,
                Severity::Error => 20,
                Severity::Critical => 40,
            };
        }
        100u32.saturating_sub(penalty)
    }

    /// Overall health grade, `A` through `F`.
    pub fn grade(&self) -> AuditGrade {
        match self.health_score() {
            90..=100 => AuditGrade::A,
            80..=89 => AuditGrade::B,
            70..=79 => AuditGrade::C,
            60..=69 => AuditGrade::D,
            _ => AuditGrade::F,
        }
    }

    /// Deterministic exit status under `policy`.
    pub fn exit_status(&self, policy: &SeverityPolicy) -> AuditExitStatus {
        policy.status_for(self.max_severity())
    }

    /// Exit code under `policy`: `0` for pass or warning-only (by default), `1` for fail.
    pub fn exit_code(&self, policy: &SeverityPolicy) -> i32 {
        self.exit_status(policy).exit_code(policy)
    }

    /// Render a standalone dark-mode HTML dashboard.
    pub fn to_html(&self) -> String {
        let mut out = String::new();
        let grade = self.grade();
        let _ = write!(
            out,
            "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">\
             <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
             <title>Soroban Testkit Audit Dashboard</title>\
             <style>\
             :root{{color-scheme:dark;}}\
             body{{margin:0;padding:2rem;background:#0d1117;color:#e6edf3;font-family:system-ui,sans-serif;}}\
             h1,h2{{margin:0 0 .75rem;}}\
             .summary,.section{{background:#161b22;border:1px solid #30363d;border-radius:10px;padding:1rem 1.25rem;margin-bottom:1rem;}}\
             .grade{{font-size:2.5rem;font-weight:700;color:#58a6ff;}}\
             table{{width:100%;border-collapse:collapse;margin-top:.5rem;}}\
             th,td{{text-align:left;padding:.35rem .5rem;border-bottom:1px solid #30363d;}}\
             .severity{{font-weight:700;text-transform:uppercase;}}\
             .severity-info{{color:#79c0ff;}} .severity-warning{{color:#d29922;}}\
             .severity-error{{color:#f85149;}} .severity-critical{{color:#ff7b72;}}\
             code{{background:#0d1117;padding:.1rem .3rem;border-radius:4px;}}\
             </style></head><body>"
        );
        out.push_str("<h1>Soroban Testkit Audit Dashboard</h1>");
        let _ = write!(
            out,
            "<div class=\"summary\"><div class=\"grade\">Grade {}</div>\
             <div>Health score: {} / 100</div>\
             <div>Findings: {} total ({} critical, {} error, {} warning, {} info)</div>",
            grade.as_str(),
            self.health_score(),
            self.total_findings(),
            self.count_severity(Severity::Critical),
            self.count_severity(Severity::Error),
            self.count_severity(Severity::Warning),
            self.count_severity(Severity::Info),
        );
        if self.sections.is_empty() {
            out.push_str("<p>No audit sections ran.</p>");
        }
        out.push_str("</div>");

        for section in &self.sections {
            let _ = write!(
                out,
                "<div class=\"section\"><h2>{} <code>{}</code></h2>",
                escape_html(&section.title),
                section.kind.as_str()
            );
            if !section.metrics.is_empty() {
                out.push_str("<table><thead><tr><th>Metric</th><th>Value</th></tr></thead><tbody>");
                for metric in &section.metrics {
                    let _ = write!(
                        out,
                        "<tr><td>{}</td><td>{}</td></tr>",
                        escape_html(&metric.name),
                        escape_html(&metric.value)
                    );
                }
                out.push_str("</tbody></table>");
            }
            if section.findings.is_empty() {
                out.push_str("<p>No findings.</p>");
            } else {
                out.push_str(
                    "<table><thead><tr><th>Severity</th><th>Message</th></tr></thead><tbody>",
                );
                for finding in &section.findings {
                    let _ = write!(
                        out,
                        "<tr><td class=\"severity severity-{}\">{}</td><td>{}</td></tr>",
                        finding.severity.as_str(),
                        finding.severity.as_str(),
                        escape_html(&finding.message)
                    );
                }
                out.push_str("</tbody></table>");
            }
            out.push_str("</div>");
        }
        out.push_str("</body></html>\n");
        out
    }

    /// Render a compact GitHub pull-request Markdown summary.
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("## Soroban Testkit Audit Summary\n\n");
        let _ = writeln!(
            out,
            "**Grade:** {} ({}/100)",
            self.grade().as_str(),
            self.health_score()
        );
        let _ = writeln!(
            out,
            "**Findings:** {} ({} critical, {} error, {} warning, {} info)\n",
            self.total_findings(),
            self.count_severity(Severity::Critical),
            self.count_severity(Severity::Error),
            self.count_severity(Severity::Warning),
            self.count_severity(Severity::Info),
        );

        if self.sections.is_empty() {
            out.push_str("_No audit sections ran._\n");
            return out;
        }

        out.push_str("| Section | Metrics | Findings |\n| :--- | :--- | :--- |\n");
        for section in &self.sections {
            let metrics = if section.metrics.is_empty() {
                "-".to_string()
            } else {
                section
                    .metrics
                    .iter()
                    .map(|metric| format!("{}: {}", metric.name, metric.value))
                    .collect::<Vec<_>>()
                    .join("; ")
            };
            let _ = writeln!(
                out,
                "| `{}` {} | {} | {} |",
                section.kind.as_str(),
                escape_markdown(&section.title),
                escape_markdown(&metrics),
                section.findings.len()
            );
        }

        out.push('\n');
        for section in &self.sections {
            if section.findings.is_empty() {
                continue;
            }
            let _ = writeln!(out, "### {}\n", section.title);
            for finding in &section.findings {
                let _ = writeln!(
                    out,
                    "- `{}` {}",
                    finding.severity.as_str(),
                    escape_markdown(&finding.message)
                );
            }
            out.push('\n');
        }
        out
    }

    /// Render a SARIF v2.1.0 JSON report.
    pub fn to_sarif(&self) -> String {
        let mut rules = Vec::new();
        let mut results = Vec::new();
        for (index, section) in self.sections.iter().enumerate() {
            rules.push(json!({
                "id": format!("testkit/{}", section.kind.as_str()),
                "name": section.title,
                "shortDescription": {
                    "text": format!("{} audit findings", section.kind.as_str())
                }
            }));
            for finding in &section.findings {
                results.push(json!({
                    "ruleId": format!("testkit/{}", section.kind.as_str()),
                    "ruleIndex": index,
                    "level": finding.severity.sarif_level(),
                    "message": { "text": finding.message },
                    "properties": {
                        "severity": finding.severity.as_str(),
                        "section": section.kind.as_str()
                    }
                }));
            }
        }
        let sarif: Value = json!({
            "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
            "version": "2.1.0",
            "runs": [{
                "tool": {
                    "driver": {
                        "name": "soroban-testkit",
                        "version": env!("CARGO_PKG_VERSION"),
                        "rules": rules
                    }
                },
                "results": results,
                "properties": {
                    "grade": self.grade().as_str(),
                    "healthScore": self.health_score(),
                    "sections": self.sections.iter().map(|s| s.kind.as_str()).collect::<Vec<_>>()
                }
            }]
        });
        serde_json::to_string_pretty(&sarif)
            .unwrap_or_else(|_| "{\"version\":\"2.1.0\",\"runs\":[]}".to_string())
    }
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

fn escape_markdown(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}

/// Builder that aggregates audit sections into an [`AuditSummary`].
#[derive(Debug, Clone, Default)]
pub struct SuiteAuditDashboard {
    summary: AuditSummary,
    policy: SeverityPolicy,
}

impl SuiteAuditDashboard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_policy(mut self, policy: SeverityPolicy) -> Self {
        self.policy = policy;
        self
    }

    pub fn add_section(mut self, section: AuditSection) -> Self {
        self.summary.push_section(section);
        self
    }

    /// Add a generic finding under a custom section.
    pub fn add_finding(
        mut self,
        kind: AuditKind,
        title: impl Into<String>,
        severity: Severity,
        message: impl Into<String>,
    ) -> Self {
        let title = title.into();
        if let Some(section) = self
            .summary
            .sections
            .iter_mut()
            .find(|section| section.kind == kind && section.title == title)
        {
            section.findings.push(AuditFinding::new(severity, message));
        } else {
            self.summary
                .push_section(AuditSection::new(kind, title).finding(severity, message));
        }
        self
    }

    /// Add budget metrics from a captured budget snapshot.
    pub fn add_budget(mut self, label: impl Into<String>, snapshot: &BudgetSnapshot) -> Self {
        self.summary.push_section(
            AuditSection::new(AuditKind::Budget, label)
                .metric("cpu_insns", snapshot.cpu_insns.to_string())
                .metric("mem_bytes", snapshot.mem_bytes.to_string()),
        );
        self
    }

    /// Add footprint metrics from a captured footprint snapshot.
    pub fn add_footprint(mut self, label: impl Into<String>, snapshot: &FootprintSnapshot) -> Self {
        self.summary.push_section(
            AuditSection::new(AuditKind::Footprint, label)
                .metric("entries", snapshot.len().to_string())
                .metric("total_bytes", snapshot.total_bytes().to_string()),
        );
        self
    }

    /// Add TTL metrics from an inspector. Expired entries become error findings.
    pub fn add_ttl(mut self, label: impl Into<String>, inspector: &TtlInspector) -> Self {
        let mut section = AuditSection::new(AuditKind::Ttl, label)
            .metric("ttl_ledgers", inspector.ttl().to_string())
            .metric("status", inspector.status().as_str().to_string());
        if !inspector.is_live() {
            section = section.finding(
                Severity::Error,
                format!("{} is {}", inspector.describe(), inspector.status()),
            );
        }
        self.summary.push_section(section);
        self
    }

    /// Add reentrancy violations as error findings.
    pub fn add_reentrancy(mut self, label: impl Into<String>, report: &ReentrancyReport) -> Self {
        let mut section = AuditSection::new(AuditKind::Reentrancy, label)
            .metric("violations", report.violations().len().to_string());
        for violation in report.violations() {
            section = section.finding(Severity::Error, violation.to_string());
        }
        self.summary.push_section(section);
        self
    }

    /// Add namespace collisions as error findings and bare keys as warnings.
    pub fn add_namespace(mut self, label: impl Into<String>, report: &NamespaceReport) -> Self {
        let mut section = AuditSection::new(AuditKind::Namespace, label)
            .metric("collisions", report.collisions().len().to_string())
            .metric(
                "un_namespaced",
                report.un_namespaced_keys().len().to_string(),
            );
        for collision in report.collisions() {
            section = section.finding(Severity::Error, format!("collision: {collision}"));
        }
        for record in report.un_namespaced_keys() {
            section = section.finding(
                Severity::Warning,
                format!(
                    "un-namespaced key `{}` in module `{}`",
                    record.key, record.module
                ),
            );
        }
        self.summary.push_section(section);
        self
    }

    /// Add coverage metrics; uninvoked entry points become warning findings.
    pub fn add_coverage(mut self, label: impl Into<String>, report: &CoverageReport) -> Self {
        let mut section = AuditSection::new(AuditKind::Coverage, label)
            .metric(
                "overall_coverage_percent",
                format!("{:.1}", report.overall_coverage_percent),
            )
            .metric("uninvoked", report.total_uninvoked.to_string());
        for (contract, function) in report.uninvoked_entry_points() {
            section = section.finding(
                Severity::Warning,
                format!("uninvoked entry point `{function}` in `{contract}`"),
            );
        }
        self.summary.push_section(section);
        self
    }

    pub fn summary(&self) -> &AuditSummary {
        &self.summary
    }

    pub fn build(self) -> AuditSummary {
        self.summary
    }

    pub fn exit_code(&self) -> i32 {
        self.summary.exit_code(&self.policy)
    }

    pub fn exit_status(&self) -> AuditExitStatus {
        self.summary.exit_status(&self.policy)
    }

    pub fn to_html(&self) -> String {
        self.summary.to_html()
    }

    pub fn to_markdown(&self) -> String {
        self.summary.to_markdown()
    }

    pub fn to_sarif(&self) -> String {
        self.summary.to_sarif()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::budget::BudgetSnapshot;
    use crate::coverage::CoverageReport;
    use crate::footprint::FootprintSnapshot;
    use crate::namespace_auditor::NamespaceAuditor;
    use crate::reentrancy::ReentrancyGuardAuditor;

    #[test]
    fn grade_and_exit_status_follow_severity_policy() {
        let clean = SuiteAuditDashboard::new()
            .add_finding(AuditKind::Custom, "custom", Severity::Info, "note")
            .build();
        assert_eq!(clean.grade(), AuditGrade::A);
        assert_eq!(clean.to_markdown(), clean.to_markdown());
        assert_eq!(
            clean.exit_status(&SeverityPolicy::default()),
            AuditExitStatus::Pass
        );
        assert_eq!(clean.exit_code(&SeverityPolicy::default()), 0);

        let warned = SuiteAuditDashboard::new()
            .add_finding(AuditKind::Custom, "custom", Severity::Warning, "watch")
            .build();
        assert_eq!(warned.grade(), AuditGrade::A);
        assert_eq!(
            warned.exit_status(&SeverityPolicy::default()),
            AuditExitStatus::Warn
        );
        assert_eq!(warned.exit_code(&SeverityPolicy::default()), 0);
        let strict = SeverityPolicy::default()
            .fail_at(Severity::Warning)
            .warning_exit_code(2);
        assert_eq!(warned.exit_code(&strict), 1);

        let failed = SuiteAuditDashboard::new()
            .add_finding(AuditKind::Custom, "custom", Severity::Critical, "boom")
            .build();
        assert_eq!(failed.grade(), AuditGrade::D);
        assert_eq!(failed.exit_code(&SeverityPolicy::default()), 1);
    }

    #[test]
    fn html_escapes_untrusted_text_and_is_standalone() {
        let summary = SuiteAuditDashboard::new()
            .add_section(
                AuditSection::new(AuditKind::Custom, "<script>alert('x')</script>")
                    .metric("k&v", "<b>")
                    .finding(Severity::Error, "a < b && c > d"),
            )
            .build();
        let html = summary.to_html();
        assert!(html.starts_with("<!DOCTYPE html>"));
        assert!(html.contains("background:#0d1117"));
        assert!(!html.contains("<script>alert"));
        assert!(html.contains("&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt;"));
        assert!(html.contains("a &lt; b &amp;&amp; c &gt; d"));
        assert!(html.contains("k&amp;v"));
    }

    #[test]
    fn sarif_is_valid_v2_1_0_json() {
        let summary = SuiteAuditDashboard::new()
            .add_section(
                AuditSection::new(AuditKind::Budget, "call costs")
                    .finding(Severity::Warning, "cpu near ceiling"),
            )
            .build();
        let json: Value = serde_json::from_str(&summary.to_sarif()).expect("valid JSON");
        assert_eq!(json["version"], "2.1.0");
        assert!(json["$schema"].as_str().unwrap().contains("sarif-2.1.0"));
        let run = &json["runs"][0];
        assert_eq!(run["tool"]["driver"]["name"], "soroban-testkit");
        assert_eq!(run["results"][0]["level"], "warning");
        assert_eq!(run["results"][0]["ruleId"], "testkit/budget");
    }

    #[test]
    fn partial_dashboards_handle_any_section_subset() {
        let empty = SuiteAuditDashboard::new().build();
        assert!(empty.to_html().contains("No audit sections ran"));
        assert!(empty.to_markdown().contains("No audit sections ran"));
        let sarif: Value = serde_json::from_str(&empty.to_sarif()).unwrap();
        assert!(sarif["runs"][0]["results"].as_array().unwrap().is_empty());

        let partial = SuiteAuditDashboard::new()
            .add_budget(
                "mint",
                &BudgetSnapshot {
                    cpu_insns: 10,
                    mem_bytes: 20,
                },
            )
            .add_footprint("vault", &FootprintSnapshot::default())
            .build();
        assert!(partial.has_section(AuditKind::Budget));
        assert!(partial.has_section(AuditKind::Footprint));
        assert!(!partial.has_section(AuditKind::Coverage));
        assert!(!partial.to_html().contains("call costs"));
    }

    #[test]
    fn aggregates_reentrancy_namespace_and_coverage_reports() {
        let mut auditor = ReentrancyGuardAuditor::new();
        auditor
            .enter_frame("CVAULT", "withdraw")
            .external_call("CVAULT", "CTOKEN", "transfer")
            .exit_frame("CVAULT", "withdraw");
        let reentrancy = auditor.audit();

        let mut ns = NamespaceAuditor::default();
        ns.record("ownable", "admin").record("pausable", "admin");
        let namespace = ns.audit();

        let coverage = CoverageReport {
            total_contracts: 1,
            total_functions: 2,
            total_invoked: 1,
            total_uninvoked: 1,
            total_ignored: 0,
            overall_coverage_percent: 50.0,
            contracts: Default::default(),
        };

        let summary = SuiteAuditDashboard::new()
            .add_reentrancy("vault", &reentrancy)
            .add_namespace("vault", &namespace)
            .add_coverage("suite", &coverage)
            .build();
        assert!(summary.has_section(AuditKind::Reentrancy));
        assert!(summary.has_section(AuditKind::Namespace));
        assert!(summary.has_section(AuditKind::Coverage));
        assert!(summary.count_severity(Severity::Error) >= 2);
        assert!(summary.to_markdown().contains("reentrancy"));
        assert!(summary.to_markdown().contains("coverage"));
    }
}
