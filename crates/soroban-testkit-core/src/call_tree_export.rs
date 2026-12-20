//! Exporting a traced call tree with self and cumulative costs.
//!
//! [`CallTracer`] records what each frame cost including its sub-calls.
//! [`CallTreeExporter`] splits that into the cost of the frame itself and of the
//! tree below it, marks the hot frames, and writes the result as a Mermaid
//! flowchart, Graphviz DOT, folded flamegraph stacks or JSON.
//!
//! ```rust
//! use soroban_sdk::{contract, contractimpl, Env};
//! use soroban_testkit_core::tracer::CallTracer;
//!
//! #[contract]
//! pub struct Leaf;
//!
//! #[contractimpl]
//! impl Leaf {
//!     pub fn ping(_env: Env) -> u32 {
//!         1
//!     }
//! }
//!
//! # fn main() {
//! let env = Env::default();
//! let leaf = env.register(Leaf, ());
//! let trace = CallTracer::capture(&env, || LeafClient::new(&env, &leaf).ping())
//!     .with_label(&leaf, "leaf");
//!
//! let export = trace.exporter().with_hot_threshold_percent(30.0);
//! println!("{}", export.to_mermaid());
//! println!("{}", export.to_dot());
//! println!("{}", export.to_folded_stacks());
//! println!("{}", export.to_json_string());
//! # }
//! ```
//!
//! # What "hot" means
//!
//! A frame is hot when its **self** CPU is more than the threshold share of its
//! root's cumulative CPU. Cumulative cost would mark every root and every frame
//! on the way down to the expensive one.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::Serialize;

use crate::tracer::{CallTracer, TraceFrame};

/// The share of the root's CPU above which a frame is hot by default.
pub const DEFAULT_HOT_THRESHOLD_PERCENT: f64 = 30.0;

/// One frame of an exported tree.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CallTreeNode {
    /// `label::function`, as [`CallTracer::call_name`] writes it.
    pub name: String,
    pub contract: String,
    pub function: String,
    pub depth: u32,
    /// `ok`, `unknown`, or the error the frame failed with.
    pub outcome: String,
    pub self_cpu_insns: u64,
    pub total_cpu_insns: u64,
    pub self_mem_bytes: u64,
    pub total_mem_bytes: u64,
    /// Self CPU as a percentage of the root's cumulative CPU.
    pub self_cpu_percent: f64,
    pub hot: bool,
    pub children: Vec<CallTreeNode>,
}

impl CallTreeNode {
    /// `total` is what was metered, raised to the children's sum in the event
    /// the meter reported less, so that self costs always add up to the total.
    fn build(frame: &TraceFrame, name: &dyn Fn(&TraceFrame) -> String) -> Self {
        let children: Vec<Self> = frame
            .children
            .iter()
            .map(|child| Self::build(child, name))
            .collect();
        let child_cpu: u64 = children.iter().map(|c| c.total_cpu_insns).sum();
        let child_mem: u64 = children.iter().map(|c| c.total_mem_bytes).sum();
        let total_cpu_insns = frame.cpu_insns.max(child_cpu);
        let total_mem_bytes = frame.mem_bytes.max(child_mem);
        Self {
            name: name(frame),
            contract: frame.contract.to_string(),
            function: frame.function.clone(),
            depth: frame.depth,
            outcome: frame.outcome.to_string(),
            self_cpu_insns: total_cpu_insns - child_cpu,
            total_cpu_insns,
            self_mem_bytes: total_mem_bytes - child_mem,
            total_mem_bytes,
            self_cpu_percent: 0.0,
            hot: false,
            children,
        }
    }

    fn mark(&mut self, root_cpu: u64, threshold: f64) {
        self.self_cpu_percent = if root_cpu == 0 {
            0.0
        } else {
            self.self_cpu_insns as f64 * 100.0 / root_cpu as f64
        };
        self.hot = self.self_cpu_percent > threshold;
        for child in &mut self.children {
            child.mark(root_cpu, threshold);
        }
    }

    fn label_lines(&self) -> [String; 3] {
        let outcome = if self.outcome == "ok" {
            String::new()
        } else {
            format!(" [{}]", self.outcome)
        };
        [
            format!("{}{outcome}", self.name),
            format!(
                "cpu self={} total={} ({:.1}% self)",
                self.self_cpu_insns, self.total_cpu_insns, self.self_cpu_percent
            ),
            format!(
                "mem self={} total={}",
                self.self_mem_bytes, self.total_mem_bytes
            ),
        ]
    }
}

/// A call tree with costs attributed per frame, ready to render.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CallTreeExporter {
    hot_threshold_percent: f64,
    roots: Vec<CallTreeNode>,
}

impl CallTracer {
    /// The traced calls, ready to export.
    pub fn exporter(&self) -> CallTreeExporter {
        CallTreeExporter::new(self)
    }
}

impl CallTreeExporter {
    /// Attribute costs for every top-level call `tracer` recorded.
    pub fn new(tracer: &CallTracer) -> Self {
        Self::from_frames(tracer.roots(), &|frame| tracer.call_name(frame))
    }

    fn from_frames(frames: &[TraceFrame], name: &dyn Fn(&TraceFrame) -> String) -> Self {
        Self {
            hot_threshold_percent: DEFAULT_HOT_THRESHOLD_PERCENT,
            roots: frames
                .iter()
                .map(|frame| CallTreeNode::build(frame, name))
                .collect(),
        }
        .with_hot_threshold_percent(DEFAULT_HOT_THRESHOLD_PERCENT)
    }

    /// Mark frames whose self CPU is more than `percent` of their root's CPU.
    pub fn with_hot_threshold_percent(mut self, percent: f64) -> Self {
        self.hot_threshold_percent = percent;
        for root in &mut self.roots {
            root.mark(root.total_cpu_insns, percent);
        }
        self
    }

    /// One tree per top-level call, oldest first.
    pub fn roots(&self) -> &[CallTreeNode] {
        &self.roots
    }

    /// Every frame, depth first, in the order the calls were made.
    pub fn nodes(&self) -> Vec<&CallTreeNode> {
        fn walk<'a>(node: &'a CallTreeNode, out: &mut Vec<&'a CallTreeNode>) {
            out.push(node);
            for child in &node.children {
                walk(child, out);
            }
        }
        let mut out = Vec::new();
        for root in &self.roots {
            walk(root, &mut out);
        }
        out
    }

    /// The frames over the hot threshold.
    pub fn hot_nodes(&self) -> Vec<&CallTreeNode> {
        self.nodes().into_iter().filter(|n| n.hot).collect()
    }

    /// Parent and child positions in [`nodes`](Self::nodes).
    fn edges(&self) -> Vec<(usize, usize)> {
        let mut edges = Vec::new();
        // The ancestors of the node being visited.
        let mut path: Vec<(usize, u32)> = Vec::new();
        for (index, node) in self.nodes().into_iter().enumerate() {
            while path.last().is_some_and(|(_, depth)| *depth >= node.depth) {
                path.pop();
            }
            if let Some((parent, _)) = path.last() {
                edges.push((*parent, index));
            }
            path.push((index, node.depth));
        }
        edges
    }

    /// A Mermaid `flowchart TD`, hot frames styled with the `hot` class.
    pub fn to_mermaid(&self) -> String {
        let mut out = String::from("flowchart TD\n");
        let nodes = self.nodes();
        for (index, node) in nodes.iter().enumerate() {
            let label = node.label_lines().map(|line| mermaid_label(&line));
            let _ = writeln!(out, "    n{index}[\"{}\"]", label.join("<br/>"));
        }
        for (parent, child) in self.edges() {
            let _ = writeln!(out, "    n{parent} --> n{child}");
        }
        let hot: Vec<String> = nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| node.hot)
            .map(|(index, _)| format!("n{index}"))
            .collect();
        if !hot.is_empty() {
            out.push_str("    classDef hot fill:#ffd6d6,stroke:#c00000,stroke-width:2px\n");
            let _ = writeln!(out, "    class {} hot", hot.join(","));
        }
        out
    }

    /// A Graphviz `digraph`, hot frames filled.
    pub fn to_dot(&self) -> String {
        let mut out = String::from("digraph call_tree {\n    node [shape=box];\n");
        for (index, node) in self.nodes().iter().enumerate() {
            let label = node.label_lines().map(|line| dot_label(&line));
            let style = if node.hot {
                ", style=filled, fillcolor=\"#ffd6d6\", color=\"#c00000\""
            } else {
                ""
            };
            let _ = writeln!(
                out,
                "    n{index} [label=\"{}\"{style}];",
                label.join("\\n")
            );
        }
        for (parent, child) in self.edges() {
            let _ = writeln!(out, "    n{parent} -> n{child};");
        }
        out.push_str("}\n");
        out
    }

    /// Folded stacks of self CPU, the input of `flamegraph.pl` and `inferno`:
    /// one `root;child;leaf <cpu>` line per distinct path, sorted. The values
    /// add up to the roots' cumulative CPU.
    pub fn to_folded_stacks(&self) -> String {
        fn walk(node: &CallTreeNode, prefix: &str, out: &mut BTreeMap<String, u64>) {
            let frame = node.name.replace(';', ":").replace(['\n', '\r'], " ");
            let path = if prefix.is_empty() {
                frame
            } else {
                format!("{prefix};{frame}")
            };
            let total = out.entry(path.clone()).or_insert(0);
            *total = total.saturating_add(node.self_cpu_insns);
            for child in &node.children {
                walk(child, &path, out);
            }
        }
        let mut stacks = BTreeMap::new();
        for root in &self.roots {
            walk(root, "", &mut stacks);
        }
        stacks
            .iter()
            .map(|(path, cpu)| format!("{path} {cpu}\n"))
            .collect()
    }

    /// The threshold and the trees as pretty-printed JSON.
    pub fn to_json_string(&self) -> String {
        // A non-finite threshold serialises as `null`; nothing else can fail.
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

/// Escape text for a quoted Mermaid node label with its entity codes.
fn mermaid_label(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '"' => out.push_str("#quot;"),
            '#' => out.push_str("#35;"),
            '&' => out.push_str("#amp;"),
            '<' => out.push_str("#lt;"),
            '>' => out.push_str("#gt;"),
            // A leading backtick switches to Markdown labels, and `%%{` opens
            // a directive.
            '`' => out.push_str("#96;"),
            '%' => out.push_str("#37;"),
            '\n' | '\r' => out.push(' '),
            _ => out.push(c),
        }
    }
    out
}

/// Escape text for a double-quoted DOT string.
fn dot_label(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace(['\n', '\r'], " ")
}

#[cfg(test)]
mod tests {
    use super::{CallTreeExporter, CallTreeNode};
    use crate::tracer::{CallOutcome, CallTracer, TraceFrame};
    use soroban_env_host::xdr::{ContractId, Hash, ScAddress};
    use soroban_sdk::{contract, contractimpl, vec, Address, Env, IntoVal, Symbol, Val, Vec};

    #[contract]
    pub struct Leaf;

    #[contractimpl]
    impl Leaf {
        pub fn work(_env: Env) -> u32 {
            1
        }
    }

    #[contract]
    pub struct Hop;

    #[contractimpl]
    impl Hop {
        pub fn forward(env: Env, next: Address, function: Symbol, args: Vec<Val>) -> u32 {
            env.invoke_contract(&next, &function, args)
        }
    }

    /// A real trace `depth` frames deep, labelled `c1`, `c2`, `c3`.
    fn trace(depth: u32) -> CallTracer {
        let env = Env::default();
        let leaf = env.register(Leaf, ());
        let middle = env.register(Hop, ());
        let top = env.register(Hop, ());
        let work = Symbol::new(&env, "work");
        let no_args: Vec<Val> = Vec::new(&env);
        let tracer = match depth {
            0 => CallTracer::new(),
            1 => CallTracer::capture(&env, || LeafClient::new(&env, &leaf).work()),
            2 => CallTracer::capture(&env, || {
                HopClient::new(&env, &top).forward(&leaf, &work, &no_args)
            }),
            _ => {
                let args: Vec<Val> = vec![
                    &env,
                    leaf.into_val(&env),
                    work.into_val(&env),
                    no_args.into_val(&env),
                ];
                CallTracer::capture(&env, || {
                    HopClient::new(&env, &top).forward(
                        &middle,
                        &Symbol::new(&env, "forward"),
                        &args,
                    )
                })
            }
        };
        let (first, second) = match depth {
            1 => (&leaf, None),
            2 => (&top, Some(&leaf)),
            _ => (&top, Some(&middle)),
        };
        let mut tracer = tracer.with_label(first, "c1");
        if let Some(second) = second {
            tracer.label(second, "c2");
        }
        if depth == 3 {
            tracer.label(&leaf, "c3");
        }
        tracer
    }

    fn frame(depth: u32, cpu: u64, children: std::vec::Vec<TraceFrame>) -> TraceFrame {
        TraceFrame {
            depth,
            contract: ScAddress::Contract(ContractId(Hash([0; 32]))),
            function: "f".to_string(),
            cpu_insns: cpu,
            mem_bytes: cpu / 2,
            outcome: CallOutcome::Success,
            children,
        }
    }

    fn assert_reconciles(node: &CallTreeNode) {
        fn sums(node: &CallTreeNode) -> (u64, u64) {
            node.children
                .iter()
                .map(sums)
                .fold((node.self_cpu_insns, node.self_mem_bytes), |a, b| {
                    (a.0 + b.0, a.1 + b.1)
                })
        }
        assert_eq!(sums(node), (node.total_cpu_insns, node.total_mem_bytes));
        node.children.iter().for_each(assert_reconciles);
    }

    fn folded_total(folded: &str) -> u64 {
        folded
            .lines()
            .map(|line| line.rsplit_once(' ').unwrap().1.parse::<u64>().unwrap())
            .sum()
    }

    #[test]
    fn depth_zero_exports_empty_documents() {
        let export = trace(0).exporter();

        assert_eq!(export.to_mermaid(), "flowchart TD\n");
        assert_eq!(
            export.to_dot(),
            "digraph call_tree {\n    node [shape=box];\n}\n"
        );
        assert_eq!(export.to_folded_stacks(), "");
        let json: serde_json::Value = serde_json::from_str(&export.to_json_string()).unwrap();
        assert_eq!(json["roots"], serde_json::json!([]));
    }

    #[test]
    fn depths_one_to_three_reconcile_in_all_four_formats() {
        for depth in 1..=3u32 {
            let tracer = trace(depth);
            let export = CallTreeExporter::new(&tracer);
            let root = &export.roots()[0];
            let frames = depth as usize;

            assert_eq!(export.nodes().len(), frames);
            assert_eq!(root.total_cpu_insns, tracer.root().unwrap().cpu_insns);
            assert_eq!(root.total_mem_bytes, tracer.root().unwrap().mem_bytes);
            assert_reconciles(root);

            let mermaid = export.to_mermaid();
            assert!(
                mermaid.starts_with("flowchart TD\n    n0[\"c1::"),
                "{mermaid}"
            );
            assert_eq!(mermaid.matches("[\"").count(), frames);
            assert_eq!(mermaid.matches(" --> ").count(), frames - 1);

            let dot = export.to_dot();
            assert!(dot.starts_with("digraph call_tree {\n"), "{dot}");
            assert!(dot.ends_with("}\n"), "{dot}");
            assert_eq!(dot.matches("[label=\"").count(), frames);
            assert_eq!(dot.matches(" -> ").count(), frames - 1);

            let folded = export.to_folded_stacks();
            assert_eq!(folded.lines().count(), frames);
            assert_eq!(folded_total(&folded), root.total_cpu_insns);
            assert!(folded.lines().last().unwrap().matches(';').count() == frames - 1);

            let json: serde_json::Value = serde_json::from_str(&export.to_json_string()).unwrap();
            let mut node = &json["roots"][0];
            for level in 1..=depth {
                assert_eq!(node["depth"], level);
                node = &node["children"][0];
            }
            assert!(node.is_null());
        }
    }

    #[test]
    fn siblings_hang_off_the_same_parent_and_share_a_folded_line() {
        let tree = frame(
            1,
            100,
            std::vec![
                frame(2, 30, std::vec![frame(3, 10, std::vec![])]),
                frame(2, 40, std::vec![])
            ],
        );
        let export = CallTreeExporter::from_frames(&[tree], &|f| format!("d{}", f.depth));

        let dot = export.to_dot();
        for edge in ["n0 -> n1;", "n1 -> n2;", "n0 -> n3;"] {
            assert!(dot.contains(edge), "{dot}");
        }
        assert_eq!(export.to_folded_stacks(), "d1 30\nd1;d2 60\nd1;d2;d3 10\n");
        assert_reconciles(&export.roots()[0]);
    }

    #[test]
    fn totals_reconcile_even_when_children_outweigh_their_parent() {
        let tree = frame(
            1,
            10,
            std::vec![frame(2, 8, std::vec![]), frame(2, 8, std::vec![])],
        );
        let export = CallTreeExporter::from_frames(&[tree], &|_| "f".to_string());

        let root = &export.roots()[0];
        assert_eq!((root.self_cpu_insns, root.total_cpu_insns), (0, 16));
        assert_reconciles(root);
    }

    #[test]
    fn frames_over_the_threshold_share_of_root_cpu_are_hot() {
        let tree = frame(
            1,
            100,
            std::vec![frame(2, 31, std::vec![]), frame(2, 30, std::vec![])],
        );
        let export = CallTreeExporter::from_frames(&[tree], &|_| "f".to_string());

        // Self CPU is 39, 31 and 30 of 100: the threshold itself is not hot.
        assert_eq!(export.hot_nodes().len(), 2);
        assert!(export.to_mermaid().contains("class n0,n1 hot"));
        assert_eq!(export.to_dot().matches("style=filled").count(), 2);

        let strict = export.with_hot_threshold_percent(50.0);
        assert!(strict.hot_nodes().is_empty());
        assert!(!strict.to_mermaid().contains("classDef"));
    }

    #[test]
    fn special_characters_in_labels_are_escaped() {
        let tree = frame(1, 5, std::vec![]);
        let name = "a \"q\" <b> & #1 `c` 100% \\ x;y\nz";
        let export = CallTreeExporter::from_frames(&[tree], &|_| name.to_string());

        let mermaid = export.to_mermaid();
        assert!(
            mermaid.contains(
                "n0[\"a #quot;q#quot; #lt;b#gt; #amp; #35;1 #96;c#96; 100#37; \\ x;y z<br/>"
            ),
            "{mermaid}"
        );
        let dot = export.to_dot();
        assert!(
            dot.contains("label=\"a \\\"q\\\" <b> & #1 `c` 100% \\\\ x;y z\\n"),
            "{dot}"
        );
        assert_eq!(
            export.to_folded_stacks(),
            "a \"q\" <b> & #1 `c` 100% \\ x:y z 5\n"
        );
        let json: serde_json::Value = serde_json::from_str(&export.to_json_string()).unwrap();
        assert_eq!(json["roots"][0]["name"], name);
    }

    #[test]
    fn a_failed_frame_shows_its_error_in_the_diagrams() {
        let mut tree = frame(1, 5, std::vec![]);
        tree.outcome = CallOutcome::Error(None);
        let export = CallTreeExporter::from_frames(&[tree], &|_| "f".to_string());

        assert!(export.to_mermaid().contains("f [error]<br/>"));
        assert!(export.to_dot().contains("f [error]\\n"));
    }
}
