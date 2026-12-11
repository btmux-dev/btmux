//! The chat as text for the host's terminal: what a pane shows when the chat
//! surface is hidden, and where stdin can still answer.

use std::collections::HashSet;
use std::fmt::Write as _;

use super::event::{ChatEvent, PlanStatus, ResetKind, ToolStatus, TurnEnd, TurnUsage};

const DIM: &str = "\x1b[2m";
const BOLD: &str = "\x1b[1m";
const RED: &str = "\x1b[31m";
const GREEN: &str = "\x1b[32m";
const YELLOW: &str = "\x1b[33m";
const CYAN: &str = "\x1b[36m";
const RESET: &str = "\x1b[0m";

/// Output lines per tool result shown.
const OUTPUT_LINES: usize = 6;

#[derive(Default)]
pub struct Printer {
    /// Texts whose deltas were printed, so their finals aren't again.
    streamed: HashSet<String>,
    /// The text being streamed, which a newline must end before other output.
    open: Option<String>,
    /// The background work last printed, summed up, and its tasks' ids.
    background: Option<String>,
    background_ids: HashSet<String>,
}

impl Printer {
    /// `event` as terminal text, with `\r\n` line ends for a raw or cooked
    /// terminal alike.
    pub fn render(&mut self, event: &ChatEvent) -> String {
        let mut out = String::new();
        match event {
            ChatEvent::AssistantDelta { id, text } => {
                if self.open.as_deref() != Some(id) {
                    self.close(&mut out);
                    out.push_str("\r\n");
                    self.open = Some(id.clone());
                    self.streamed.insert(id.clone());
                }
                out.push_str(&crlf(text));
                return out;
            }
            ChatEvent::ThinkingDelta { .. } => return out,
            ChatEvent::AssistantMessage { id, text } => {
                if self.streamed.remove(id) {
                    if self.open.as_deref() == Some(id) {
                        self.close(&mut out);
                    }
                    return out;
                }
                self.close(&mut out);
                let _ = write!(out, "\r\n{}\r\n", crlf(text.trim_end()));
                return out;
            }
            _ => self.close(&mut out),
        }
        match event {
            ChatEvent::UserMessage {
                text, queued, now, ..
            } => {
                let queued = match (*queued, *now) {
                    (_, true) => " (sent now)",
                    (true, _) => " (sent during a turn)",
                    _ => "",
                };
                let _ = write!(
                    out,
                    "\r\n{BOLD}{CYAN}›{RESET} {BOLD}{}{RESET}{DIM}{queued}{RESET}\r\n",
                    crlf(text.trim_end())
                );
            }
            ChatEvent::Thinking { text, .. } => {
                let first = line(&super::drivers::headline(text));
                let _ = write!(out, "{DIM}∴ {first}{RESET}\r\n");
            }
            ChatEvent::ToolCall { title, .. } => {
                let _ = write!(out, "{GREEN}●{RESET} {}\r\n", line(title));
            }
            ChatEvent::ToolUpdate { status, output, .. } if status.ended() => {
                let mark = if *status == ToolStatus::Failed {
                    format!("{RED}✗{RESET}")
                } else {
                    format!("{DIM}⎿{RESET}")
                };
                let output = output.as_deref().unwrap_or("").trim_end();
                let lines: Vec<_> = output.lines().collect();
                if lines.is_empty() {
                    let _ = write!(out, "  {mark} {DIM}done{RESET}\r\n");
                }
                for (i, text) in lines.iter().take(OUTPUT_LINES).enumerate() {
                    let lead = if i == 0 { mark.as_str() } else { " " };
                    let text: String = line(text).chars().take(200).collect();
                    let _ = write!(out, "  {lead} {DIM}{text}{RESET}\r\n");
                }
                if lines.len() > OUTPUT_LINES {
                    let _ = write!(
                        out,
                        "    {DIM}… {} more lines{RESET}\r\n",
                        lines.len() - OUTPUT_LINES
                    );
                }
            }
            ChatEvent::Plan { entries } => {
                let _ = write!(out, "{BOLD}Plan{RESET}\r\n");
                for entry in entries {
                    let mark = match entry.status {
                        PlanStatus::Completed => "☒",
                        PlanStatus::InProgress => "▶",
                        PlanStatus::Pending => "☐",
                    };
                    let _ = write!(out, "  {mark} {}\r\n", line(&entry.content));
                }
            }
            ChatEvent::Permission {
                title,
                detail,
                options,
                ..
            } => {
                let _ = write!(out, "{YELLOW}?{RESET} {BOLD}{}{RESET}\r\n", line(title));
                if let Some(detail) = detail {
                    let _ = write!(out, "  {DIM}{}{RESET}\r\n", crlf(detail));
                }
                for (i, option) in options.iter().enumerate() {
                    let _ = write!(out, "  {}) {}\r\n", i + 1, line(&option.label));
                }
                let _ = write!(
                    out,
                    "  {DIM}Type a number and Enter, or answer in the browser.{RESET}\r\n"
                );
            }
            ChatEvent::Question { questions, .. } => {
                for question in questions {
                    let _ = write!(
                        out,
                        "{YELLOW}?{RESET} {BOLD}{}{RESET}\r\n",
                        line(&question.question)
                    );
                    for (i, option) in question.options.iter().enumerate() {
                        let _ = write!(out, "  {}) {}", i + 1, line(&option.label));
                        if let Some(description) =
                            option.description.as_deref().filter(|d| !d.is_empty())
                        {
                            let _ = write!(out, " {DIM}– {}{RESET}", line(description));
                        }
                        out.push_str("\r\n");
                    }
                }
                let _ = write!(
                    out,
                    "  {DIM}Type a number or an answer and Enter, or answer in the browser.{RESET}\r\n"
                );
            }
            ChatEvent::RequestDone { outcome, .. } => {
                if let Some(outcome) = outcome {
                    let _ = write!(out, "  {DIM}→ {}{RESET}\r\n", line(outcome));
                }
            }
            ChatEvent::TurnEnded {
                reason,
                usage,
                message,
            } => {
                let (color, label) = match reason {
                    TurnEnd::Done => (DIM, "done"),
                    TurnEnd::Interrupted => (YELLOW, "interrupted"),
                    TurnEnd::Superseded => (DIM, "stopped for the next message"),
                    TurnEnd::Error => (RED, "error"),
                    TurnEnd::Limit => (RED, "limit reached"),
                };
                let usage = usage.as_ref().map(usage_text).unwrap_or_default();
                let _ = write!(out, "{color}── {label}{RESET}{DIM}{usage}{RESET}\r\n");
                if let Some(message) = message {
                    let _ = write!(out, "{color}{}{RESET}\r\n", crlf(message));
                }
            }
            ChatEvent::ContextReset { kind, trigger } => {
                let label = match (kind, trigger.as_deref()) {
                    (ResetKind::Cleared, _) => "context cleared",
                    (ResetKind::Compacted, Some("auto")) => "context compacted automatically",
                    (ResetKind::Compacted, _) => "context compacted",
                };
                let _ = write!(out, "{DIM}── {label} ──{RESET}\r\n");
            }
            ChatEvent::Error { message } => {
                let _ = write!(out, "{RED}{}{RESET}\r\n", crlf(message));
            }
            ChatEvent::Background { tasks } => {
                let summary = super::event::background_summary(tasks);
                let new: Vec<_> = tasks
                    .iter()
                    .filter(|task| !self.background_ids.contains(&task.id))
                    .collect();
                if summary != self.background || !new.is_empty() {
                    match &summary {
                        Some(summary) => {
                            let _ = write!(out, "{DIM}◌ background: {}{RESET}\r\n", line(summary));
                        }
                        None => {
                            let _ = write!(out, "{DIM}◌ background work ended{RESET}\r\n");
                        }
                    }
                    for task in new.iter().filter(|task| !task.description.is_empty()) {
                        let _ = write!(out, "  {DIM}{}{RESET}\r\n", line(&task.description));
                    }
                }
                self.background = summary;
                self.background_ids = tasks.iter().map(|task| task.id.clone()).collect();
            }
            ChatEvent::SessionInfo { .. }
            | ChatEvent::Context { .. }
            | ChatEvent::PromptSuggestion { .. }
            | ChatEvent::TurnStarted
            | ChatEvent::ToolUpdate { .. }
            | ChatEvent::AssistantDelta { .. }
            | ChatEvent::AssistantMessage { .. }
            | ChatEvent::ThinkingDelta { .. } => {}
        }
        out
    }

    fn close(&mut self, out: &mut String) {
        if self.open.take().is_some() {
            out.push_str("\r\n");
        }
    }
}

fn usage_text(usage: &TurnUsage) -> String {
    let mut parts = Vec::new();
    if let (Some(input), Some(output)) = (usage.input_tokens, usage.output_tokens) {
        parts.push(format!("{} in, {} out", tokens(input), tokens(output)));
    }
    if let Some(cost) = usage.cost_usd.filter(|cost| *cost > 0.0) {
        parts.push(format!("${cost:.2}"));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" · {}", parts.join(" · "))
    }
}

fn tokens(count: u64) -> String {
    if count >= 10_000 {
        format!("{}k", count / 1000)
    } else {
        count.to_string()
    }
}

/// Text with bare `\n` line ends as `\r\n`, without other control characters
/// a program could use to drive the terminal.
fn crlf(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => out.push_str("\r\n"),
            '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Text for one line: line breaks become spaces, other control characters go.
fn line(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\n' | '\r' | '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streamed_text_prints_once_and_controls_are_stripped() {
        let mut printer = Printer::default();
        let mut all = String::new();
        for event in [
            ChatEvent::AssistantDelta {
                id: "a".into(),
                text: "Hel".into(),
            },
            ChatEvent::AssistantDelta {
                id: "a".into(),
                text: "lo\x1b]52;c;x\x07\nworld".into(),
            },
            ChatEvent::AssistantMessage {
                id: "a".into(),
                text: "Hello\nworld".into(),
            },
            ChatEvent::TurnEnded {
                reason: TurnEnd::Done,
                usage: Some(TurnUsage {
                    input_tokens: Some(12_345),
                    output_tokens: Some(6),
                    cached_tokens: None,
                    cost_usd: Some(0.5),
                }),
                message: None,
            },
        ] {
            all.push_str(&printer.render(&event));
        }
        assert_eq!(all.matches("Hel").count(), 1);
        assert!(!all.contains("\x1b]"));
        assert!(all.contains("lo]52;c;x\r\nworld\r\n"));
        assert!(all.contains("12k in, 6 out · $0.50"));
    }

    #[test]
    fn every_field_drops_controls() {
        let evil = "a\x1b[1A\x1b[2K\x1b]7;file://x/tmp\x07\u{9b}2Jb\nc";
        let option = |label: &str| crate::chat::event::PermissionOption {
            id: "x".into(),
            label: label.into(),
            kind: crate::chat::event::OptionKind::AllowOnce,
        };
        let mut printer = Printer::default();
        let mut all = String::new();
        for event in [
            ChatEvent::Thinking {
                id: "t".into(),
                text: evil.into(),
            },
            ChatEvent::ToolCall {
                id: "c".into(),
                kind: crate::chat::event::ToolKind::Execute,
                title: evil.into(),
                input: serde_json::Value::Null,
                locations: vec![],
                edits: vec![],
            },
            ChatEvent::ToolUpdate {
                id: "c".into(),
                status: ToolStatus::Completed,
                title: None,
                output: Some(evil.into()),
                edits: vec![],
            },
            ChatEvent::Permission {
                request_id: "r".into(),
                title: evil.into(),
                detail: Some(evil.into()),
                tool_call_id: None,
                options: vec![option(evil)],
            },
            ChatEvent::RequestDone {
                request_id: "r".into(),
                outcome: Some(evil.into()),
            },
        ] {
            all.push_str(&printer.render(&event));
        }
        assert!(!all.contains("\x1b[1A") && !all.contains("\x1b]") && !all.contains('\u{9b}'));
        assert!(!all.contains('\x07'));
    }

    #[test]
    fn a_reset_is_one_dim_line() {
        let mut printer = Printer::default();
        printer.render(&ChatEvent::AssistantDelta {
            id: "a".into(),
            text: "hi".into(),
        });
        let reset = |kind, trigger: &str| ChatEvent::ContextReset {
            kind,
            trigger: Some(trigger.into()),
        };
        assert_eq!(
            printer.render(&reset(ResetKind::Cleared, "clear")),
            format!("\r\n{DIM}── context cleared ──{RESET}\r\n")
        );
        assert!(printer
            .render(&reset(ResetKind::Compacted, "auto"))
            .contains("context compacted automatically"));
    }

    #[test]
    fn background_work_prints_when_it_changes() {
        use crate::chat::event::{BackgroundKind, BackgroundTask};
        let mut printer = Printer::default();
        let task = |id: &str, kind| BackgroundTask {
            id: id.into(),
            kind,
            description: format!("task {id}\x1b[2J"),
        };
        let mut render = |tasks| printer.render(&ChatEvent::Background { tasks });
        let text = render(vec![task("a", BackgroundKind::Shell)]);
        assert!(text.contains("background: 1 shell") && text.contains("task a"));
        assert!(!text.contains("\x1b[2J"));
        // Restated, it prints nothing; a task's kind learned later does.
        assert_eq!(render(vec![task("a", BackgroundKind::Shell)]), "");
        let text = render(vec![task("a", BackgroundKind::Monitor)]);
        assert!(text.contains("1 monitor") && !text.contains("task a"));
        let text = render(vec![
            task("a", BackgroundKind::Monitor),
            task("b", BackgroundKind::Agent),
        ]);
        assert!(text.contains("1 monitor, 1 agent") && text.contains("task b"));
        assert!(render(vec![]).contains("background work ended"));
        assert_eq!(render(vec![]), "");
    }
}
