//! A chat's events, bounded, and what they add up to. The host and the
//! server keep one each and apply the same rules, so they agree.

use std::collections::{BTreeMap, VecDeque};

use serde::Serialize;

use super::event::{BackgroundTask, ChatEvent, ContextUsage, SeqEvent, SessionInfo, TurnEnd};

/// What a transcript keeps before shortening the oldest tool output.
pub const BUDGET: usize = 32 * 1024 * 1024;
/// What an old tool output or edit is cut to once over budget.
const KEPT_OUTPUT: usize = 2 * 1024;
/// One tool output, cut when it arrives.
pub const MAX_OUTPUT: usize = 256 * 1024;
const MAX_PENDING: usize = 16;
const MAX_SUGGESTION: usize = 4 * 1024;
const MAX_BACKGROUND: usize = 64;
const MAX_DESCRIPTION: usize = 1024;

/// How the last turn ended.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct LastTurn {
    pub reason: TurnEnd,
    pub message: Option<String>,
    #[cfg_attr(test, ts(type = "number"))]
    pub seq: u64,
}

/// What the events say now.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct ChatState {
    pub running: bool,
    pub info: SessionInfo,
    /// How full the context window was last reported.
    pub context: Option<ContextUsage>,
    /// Unanswered permissions and questions, oldest first.
    pub pending: Vec<SeqEvent>,
    pub last_turn: Option<LastTurn>,
    /// Prompts sent, including queued ones.
    #[cfg_attr(test, ts(type = "number"))]
    pub prompts: u64,
    /// The agent's guess at the next prompt, until something makes it stale.
    pub suggestion: Option<String>,
    /// The agent's background work, as last reported; a new host's agent
    /// has none.
    pub background: Vec<BackgroundTask>,
}

impl ChatState {
    fn apply(&mut self, event: &SeqEvent) {
        match &event.event {
            ChatEvent::TurnStarted => {
                self.running = true;
                self.suggestion = None;
            }
            ChatEvent::TurnEnded {
                reason, message, ..
            } => {
                self.running = false;
                // Nothing is left to answer.
                self.pending.clear();
                self.last_turn = Some(LastTurn {
                    reason: *reason,
                    message: message.clone(),
                    seq: event.seq,
                });
            }
            ChatEvent::UserMessage { .. } => {
                self.prompts += 1;
                self.suggestion = None;
            }
            // One for an earlier turn that came late.
            ChatEvent::PromptSuggestion { .. } if self.running => {}
            ChatEvent::PromptSuggestion { text } => {
                self.suggestion = Some(text.trim_end().to_owned()).filter(|text| !text.is_empty());
            }
            ChatEvent::ContextReset { .. } => self.suggestion = None,
            ChatEvent::Background { tasks } => self.background = tasks.clone(),
            ChatEvent::Permission { .. } | ChatEvent::Question { .. } => {
                let id = request_id_of(event);
                if let Some(pending) = self
                    .pending
                    .iter_mut()
                    .find(|pending| request_id_of(pending) == id)
                {
                    *pending = event.clone();
                } else if self.pending.len() < MAX_PENDING {
                    self.pending.push(event.clone());
                }
            }
            ChatEvent::RequestDone { request_id, .. } => self
                .pending
                .retain(|pending| request_id_of(pending) != Some(request_id)),
            ChatEvent::SessionInfo { info } => self.info = info.clone(),
            ChatEvent::Context { used, size } => {
                self.context = Some(ContextUsage {
                    used: *used,
                    size: *size,
                })
            }
            _ => {}
        }
    }
}

pub fn request_id_of(event: &SeqEvent) -> Option<&String> {
    match &event.event {
        ChatEvent::Permission { request_id, .. } | ChatEvent::Question { request_id, .. } => {
            Some(request_id)
        }
        _ => None,
    }
}

#[derive(Default)]
pub struct Transcript {
    events: VecDeque<(SeqEvent, usize)>,
    bytes: usize,
    budget: usize,
    last_seq: u64,
    state: ChatState,
    /// Ids of streamed texts not yet final, by their latest delta's seq.
    open: BTreeMap<String, u64>,
}

impl Transcript {
    pub fn new(budget: usize) -> Self {
        Self {
            budget,
            ..Self::default()
        }
    }

    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    pub fn state(&self) -> &ChatState {
        &self.state
    }

    /// The host ended: its suggestion is stale.
    pub fn drop_suggestion(&mut self) {
        self.state.suggestion = None;
    }

    /// A new host started: its agent runs none of the old one's work.
    pub fn drop_background(&mut self) {
        self.state.background.clear();
    }

    pub fn prepare(&self, event: ChatEvent) -> ChatEvent {
        if let ChatEvent::Permission { request_id, .. } | ChatEvent::Question { request_id, .. } =
            &event
        {
            if self.state.pending.len() >= MAX_PENDING
                && !self
                    .state
                    .pending
                    .iter()
                    .any(|pending| request_id_of(pending) == Some(request_id))
            {
                return ChatEvent::Error {
                    message: "Too many unanswered requests.".into(),
                };
            }
        }
        if let ChatEvent::PromptSuggestion { text } = &event {
            // A prompt, not an essay: a longer one is dropped.
            if text.len() > MAX_SUGGESTION {
                return ChatEvent::PromptSuggestion {
                    text: String::new(),
                };
            }
        }
        if let ChatEvent::Background { mut tasks } = event {
            tasks.truncate(MAX_BACKGROUND);
            for task in &mut tasks {
                super::event::truncate(&mut task.description, MAX_DESCRIPTION);
                super::event::truncate(&mut task.id, MAX_DESCRIPTION);
            }
            return ChatEvent::Background { tasks };
        }
        super::event::bound_event(event)
    }

    pub fn since(&self, seq: u64) -> impl Iterator<Item = &SeqEvent> {
        let start = self.events.partition_point(|(event, _)| event.seq <= seq);
        self.events.range(start..).map(|(event, _)| event)
    }

    /// Numbers what follows after `seq`, for a chat whose earlier events
    /// another host sent.
    pub fn skip_to(&mut self, seq: u64) {
        self.last_seq = self.last_seq.max(seq);
    }

    /// Adds `event` unless its seq isn't new. A final text drops its deltas.
    pub fn push(&mut self, mut event: SeqEvent) -> bool {
        if event.seq <= self.last_seq {
            return false;
        }
        self.last_seq = event.seq;
        self.state.apply(&event);
        match &mut event.event {
            ChatEvent::AssistantDelta { id, .. } | ChatEvent::ThinkingDelta { id, .. } => {
                self.open.insert(id.clone(), event.seq);
            }
            ChatEvent::AssistantMessage { id, .. } | ChatEvent::Thinking { id, .. } => {
                if self.open.remove(id.as_str()).is_some() {
                    let id = id.clone();
                    let mut removed = 0;
                    self.events.retain(|(old, weight)| {
                        let delta = matches!(&old.event,
                            ChatEvent::AssistantDelta { id: old, .. }
                            | ChatEvent::ThinkingDelta { id: old, .. } if *old == id);
                        if delta {
                            removed += weight;
                        }
                        !delta
                    });
                    self.bytes -= removed;
                }
            }
            ChatEvent::ToolUpdate {
                output: Some(output),
                ..
            } => super::event::truncate(output, MAX_OUTPUT),
            _ => {}
        }
        let weight = event.weight();
        self.bytes += weight;
        self.events.push_back((event, weight));
        self.shrink();
        true
    }

    /// Cuts the oldest tool outputs and edits, then drops the oldest events.
    fn shrink(&mut self) {
        if self.bytes <= self.budget {
            return;
        }
        for (event, weight) in &mut self.events {
            if self.bytes <= self.budget {
                return;
            }
            match &mut event.event {
                ChatEvent::ToolUpdate { output, edits, .. } => {
                    if let Some(output) = output {
                        super::event::truncate(output, KEPT_OUTPUT);
                    }
                    cut_edits(edits);
                }
                ChatEvent::ToolCall { edits, .. } => cut_edits(edits),
                _ => continue,
            }
            let before = *weight;
            *weight = event.weight();
            self.bytes = self.bytes - before + *weight;
        }
        while self.bytes > self.budget {
            let Some((_, weight)) = self.events.pop_front() else {
                break;
            };
            self.bytes -= weight;
        }
        if let Some((first, _)) = self.events.front() {
            self.open.retain(|_, seq| *seq >= first.seq);
        } else {
            self.open.clear();
        }
    }
}

fn cut_edits(edits: &mut [super::event::FileEdit]) {
    for edit in edits {
        for text in [&mut edit.old_text, &mut edit.new_text, &mut edit.diff]
            .into_iter()
            .flatten()
        {
            super::event::truncate(text, KEPT_OUTPUT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::event::ToolStatus;

    fn at(seq: u64, event: ChatEvent) -> SeqEvent {
        SeqEvent { seq, at: 0, event }
    }

    #[test]
    fn finals_replace_deltas_and_old_seqs_are_ignored() {
        let mut transcript = Transcript::new(BUDGET);
        let delta = |seq, text: &str| {
            at(
                seq,
                ChatEvent::AssistantDelta {
                    id: "a".into(),
                    text: text.into(),
                },
            )
        };
        assert!(transcript.push(delta(1, "he")));
        assert!(transcript.push(delta(2, "llo")));
        assert!(!transcript.push(delta(2, "again")));
        assert!(transcript.push(at(
            3,
            ChatEvent::AssistantMessage {
                id: "a".into(),
                text: "hello".into()
            }
        )));
        let seqs: Vec<_> = transcript.since(0).map(|e| e.seq).collect();
        assert_eq!(seqs, [3]);
        assert_eq!(transcript.since(2).count(), 1);
        assert_eq!(transcript.last_seq(), 3);
    }

    #[test]
    fn state_tracks_turns_and_requests() {
        let mut transcript = Transcript::new(BUDGET);
        transcript.push(at(1, ChatEvent::TurnStarted));
        transcript.push(at(
            2,
            ChatEvent::Permission {
                request_id: "r".into(),
                title: "Bash".into(),
                detail: None,
                tool_call_id: None,
                options: vec![],
            },
        ));
        assert!(transcript.state().running);
        assert_eq!(transcript.state().pending.len(), 1);
        transcript.push(at(
            3,
            ChatEvent::RequestDone {
                request_id: "r".into(),
                outcome: None,
            },
        ));
        transcript.push(at(
            4,
            ChatEvent::TurnEnded {
                reason: TurnEnd::Error,
                usage: None,
                message: Some("boom".into()),
            },
        ));
        let state = transcript.state();
        assert!(!state.running && state.pending.is_empty());
        assert_eq!(state.last_turn.as_ref().unwrap().reason, TurnEnd::Error);
    }

    #[test]
    fn old_tool_output_is_cut_before_events_are_dropped() {
        let mut transcript = Transcript::new(64 * 1024);
        let output = |seq| {
            at(
                seq,
                ChatEvent::ToolUpdate {
                    id: seq.to_string(),
                    status: ToolStatus::Completed,
                    title: None,
                    output: Some("x".repeat(40 * 1024)),
                    edits: vec![],
                },
            )
        };
        transcript.push(output(1));
        transcript.push(output(2));
        let events: Vec<_> = transcript.since(0).collect();
        assert_eq!(events.len(), 2);
        let ChatEvent::ToolUpdate {
            output: Some(first),
            ..
        } = &events[0].event
        else {
            panic!()
        };
        assert!(first.len() < 4 * 1024 && first.ends_with("(truncated)"));
        for seq in 3..10 {
            transcript.push(output(seq));
        }
        assert_eq!(transcript.since(0).count(), 9);
        let mut small = Transcript::new(4 * 1024);
        for seq in 1..5 {
            small.push(output(seq));
        }
        assert!(small.since(0).count() < 4);
        assert_eq!(small.last_seq(), 4);
    }

    #[test]
    fn context_outlives_its_event() {
        let mut transcript = Transcript::new(4 * 1024);
        transcript.push(at(
            1,
            ChatEvent::Context {
                used: 42_000,
                size: Some(1_000_000),
            },
        ));
        for seq in 2..6 {
            transcript.push(at(
                seq,
                ChatEvent::AssistantMessage {
                    id: seq.to_string(),
                    text: "x".repeat(2 * 1024),
                },
            ));
        }
        assert!(transcript.since(0).all(|e| e.seq != 1));
        assert_eq!(
            transcript.state().context,
            Some(ContextUsage {
                used: 42_000,
                size: Some(1_000_000)
            })
        );
    }

    #[test]
    fn suggestions_go_stale() {
        let mut transcript = Transcript::new(BUDGET);
        let mut seq = 0;
        let mut push = |transcript: &mut Transcript, event| {
            seq += 1;
            let event = transcript.prepare(event);
            transcript.push(at(seq, event));
        };
        let suggest = |text: &str| ChatEvent::PromptSuggestion { text: text.into() };
        push(&mut transcript, suggest("run the tests"));
        assert_eq!(
            transcript.state().suggestion.as_deref(),
            Some("run the tests")
        );
        // A newer one replaces it; an empty one clears it.
        push(&mut transcript, suggest("commit this\n"));
        assert_eq!(
            transcript.state().suggestion.as_deref(),
            Some("commit this")
        );
        push(&mut transcript, suggest(" "));
        assert_eq!(transcript.state().suggestion, None);
        // TurnStarted last, as a suggestion while a turn runs is ignored.
        for stale in [
            ChatEvent::UserMessage {
                text: "hi".into(),
                images: 0,
                queued: false,
                now: false,
                automated: false,
            },
            ChatEvent::ContextReset {
                kind: crate::chat::event::ResetKind::Cleared,
                trigger: None,
            },
            ChatEvent::TurnStarted,
        ] {
            push(&mut transcript, suggest("next"));
            push(&mut transcript, stale);
            assert_eq!(transcript.state().suggestion, None);
        }
        // Others leave it: a turn's end, then its late suggestion.
        let done = || ChatEvent::TurnEnded {
            reason: TurnEnd::Done,
            usage: None,
            message: None,
        };
        push(&mut transcript, done());
        push(&mut transcript, suggest("next"));
        push(&mut transcript, done());
        assert_eq!(transcript.state().suggestion.as_deref(), Some("next"));
        // One arriving while a turn runs is late.
        push(&mut transcript, ChatEvent::TurnStarted);
        push(&mut transcript, suggest("late"));
        assert_eq!(transcript.state().suggestion, None);
        // As does a host ending.
        transcript.drop_suggestion();
        assert_eq!(transcript.state().suggestion, None);
        // An oversized one clears rather than shows.
        push(&mut transcript, suggest(&"x".repeat(MAX_SUGGESTION + 1)));
        assert_eq!(transcript.state().suggestion, None);
    }
}
