//! Task profiles: a task's settings and stages saved under a name, for new
//! tasks to start from. Kept in `task-profiles.json` beside `tasks.json`.

use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use super::{
    check_agents, check_base, check_repo, AgentSpec, MergeMode, PlanStage, Questions, ReviewStage,
    TaskSpec,
};

pub const FILE_NAME: &str = "task-profiles.json";
const MAX_NAME: usize = 64;
const MAX_PROFILES: usize = 100;

/// A task's settings without its title and description, saved under a name.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug, schemars::JsonSchema)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct TaskProfile {
    /// Saving under a profile's name replaces it.
    pub name: String,
    /// A repository for its tasks, as in a task; a task may name another.
    #[serde(default)]
    pub repo: Option<String>,
    /// A base branch for its tasks; a task may name another.
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub plan: Option<PlanStage>,
    /// `None` has the planner implement its plan, in its session.
    #[serde(default)]
    pub implementer: Option<AgentSpec>,
    #[serde(default)]
    pub stages: Vec<ReviewStage>,
    #[serde(default)]
    pub merge: MergeMode,
    #[serde(default)]
    pub planner_questions: Questions,
    #[serde(default)]
    pub implementer_questions: Questions,
    #[serde(default = "Questions::decide")]
    pub reviewer_questions: Questions,
}

impl TaskProfile {
    /// The profile with its fields cleaned, or why it can't be saved.
    pub fn checked(&self) -> Result<Self, String> {
        let name = self.name.trim().to_string();
        if name.is_empty() {
            return Err("The profile needs a name".into());
        }
        if name.chars().count() > MAX_NAME {
            return Err(format!("The name is longer than {MAX_NAME} characters"));
        }
        if name.chars().any(char::is_control) {
            return Err("The name has control characters".into());
        }
        let repo = self
            .repo
            .as_deref()
            .filter(|r| !r.trim().is_empty())
            .map(check_repo)
            .transpose()?;
        let (plan, implementer, stages) =
            check_agents(self.plan.as_ref(), self.implementer.as_ref(), &self.stages)?;
        Ok(Self {
            name,
            repo,
            base: check_base(self.base.as_deref())?,
            plan,
            implementer,
            stages,
            ..self.clone()
        })
    }

    /// `spec` with this profile's settings, refused if it has settings of its own.
    pub fn apply(&self, spec: TaskSpec) -> Result<TaskSpec, String> {
        let own_settings = spec.plan.is_some()
            || spec.implementer.is_some()
            || !spec.stages.is_empty()
            || spec.merge != MergeMode::default()
            || spec.planner_questions != Questions::Ask
            || spec.implementer_questions != Questions::Ask
            || spec.reviewer_questions != Questions::Decide;
        if own_settings {
            return Err(format!(
                "Profile {:?} sets the agents, stages, questions, and merging: leave them out",
                self.name
            ));
        }
        let given = |value: &str| !value.trim().is_empty();
        Ok(TaskSpec {
            repo: match &self.repo {
                Some(repo) if !given(&spec.repo) => repo.clone(),
                _ => spec.repo,
            },
            base: spec
                .base
                .filter(|base| given(base))
                .or_else(|| self.base.clone()),
            profile: None,
            plan: self.plan.clone(),
            implementer: self.implementer.clone(),
            stages: self.stages.clone(),
            merge: self.merge,
            planner_questions: self.planner_questions,
            implementer_questions: self.implementer_questions,
            reviewer_questions: self.reviewer_questions,
            ..spec
        })
    }
}

#[derive(Serialize, Deserialize, Default)]
struct Saved {
    #[serde(default)]
    profiles: Vec<TaskProfile>,
}

#[derive(Default)]
struct Inner {
    saved: Saved,
    path: Option<PathBuf>,
}

#[derive(Debug)]
pub enum ProfileError {
    Invalid(String),
    Missing(String),
    Write(String),
}

impl std::fmt::Display for ProfileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(message) | Self::Missing(message) | Self::Write(message) => {
                f.write_str(message)
            }
        }
    }
}

/// Every task profile, saved on each change and broadcast to control sockets.
pub struct Profiles {
    inner: Mutex<Inner>,
    events: broadcast::Sender<String>,
}

impl Profiles {
    pub fn new(events: broadcast::Sender<String>) -> Self {
        Self {
            inner: Mutex::default(),
            events,
        }
    }

    /// Loads the saved profiles and saves changes to `path` from now on.
    pub fn load(&self, path: PathBuf) {
        let saved = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<Saved>(&bytes).unwrap_or_else(|error| {
                tracing::warn!("ignoring {}: {error}", path.display());
                Saved::default()
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Saved::default(),
            Err(error) => {
                tracing::warn!("cannot read {}: {error}", path.display());
                Saved::default()
            }
        };
        let mut inner = self.inner.lock().unwrap();
        inner.saved = saved;
        inner.path = Some(path);
        self.publish(&inner.saved);
    }

    /// Every profile, by name.
    pub fn list(&self) -> Vec<TaskProfile> {
        self.inner.lock().unwrap().saved.profiles.clone()
    }

    pub fn get(&self, name: &str) -> Option<TaskProfile> {
        let name = name.trim();
        let inner = self.inner.lock().unwrap();
        inner
            .saved
            .profiles
            .iter()
            .find(|p| p.name == name)
            .cloned()
    }

    /// Checks `profile` and saves it, replacing one of the same name.
    pub fn save(&self, profile: &TaskProfile) -> Result<TaskProfile, ProfileError> {
        let profile = profile.checked().map_err(ProfileError::Invalid)?;
        let mut inner = self.inner.lock().unwrap();
        let mut saved = Saved {
            profiles: inner.saved.profiles.clone(),
        };
        let profiles = &mut saved.profiles;
        match profiles.iter().position(|p| p.name == profile.name) {
            Some(index) => profiles[index] = profile.clone(),
            None if profiles.len() >= MAX_PROFILES => {
                return Err(ProfileError::Invalid(format!(
                    "At most {MAX_PROFILES} task profiles"
                )));
            }
            None => {
                profiles.push(profile.clone());
                profiles.sort_by_cached_key(|p| (p.name.to_lowercase(), p.name.clone()));
            }
        }
        self.commit(&mut inner, saved)?;
        Ok(profile)
    }

    pub fn delete(&self, name: &str) -> Result<(), ProfileError> {
        let name = name.trim();
        let mut inner = self.inner.lock().unwrap();
        let mut saved = Saved {
            profiles: inner.saved.profiles.clone(),
        };
        saved.profiles.retain(|p| p.name != name);
        if saved.profiles.len() == inner.saved.profiles.len() {
            return Err(ProfileError::Missing(format!(
                "No task profile named {name:?}"
            )));
        }
        self.commit(&mut inner, saved)
    }

    /// `ServerMessage::TaskProfiles` with every profile.
    pub fn message(&self) -> String {
        Self::snapshot(&self.inner.lock().unwrap().saved)
    }

    fn snapshot(saved: &Saved) -> String {
        serde_json::to_string(&crate::ws::control::ServerMessage::TaskProfiles {
            profiles: saved.profiles.clone(),
        })
        .unwrap()
    }

    fn publish(&self, saved: &Saved) {
        let _ = self.events.send(Self::snapshot(saved));
    }

    fn commit(&self, inner: &mut Inner, saved: Saved) -> Result<(), ProfileError> {
        if let Some(path) = &inner.path {
            let json = serde_json::to_vec_pretty(&saved).unwrap();
            let tmp = path.with_extension("json.tmp");
            std::fs::write(&tmp, json)
                .and_then(|()| std::fs::rename(&tmp, path))
                .map_err(|error| {
                    ProfileError::Write(format!("Cannot save {}: {error}", path.display()))
                })?;
        }
        inner.saved = saved;
        // Publish under the lock so clients see snapshots in commit order.
        self.publish(&inner.saved);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{manager, spec};
    use super::super::{create, AgentCli, Fixer};
    use super::*;

    fn profile() -> TaskProfile {
        TaskProfile {
            name: " Thorough ".into(),
            repo: Some(spec().repo),
            base: Some(" main ".into()),
            plan: Some(PlanStage {
                planner: AgentSpec {
                    cli: AgentCli::Claude,
                    model: Some(" opus ".into()),
                    effort: None,
                },
                review: None,
            }),
            implementer: None,
            stages: vec![ReviewStage {
                reviewer: Some(AgentSpec {
                    cli: AgentCli::Codex,
                    model: None,
                    effort: Some("high".into()),
                }),
                fixer: Fixer::Implementer,
            }],
            merge: MergeMode::Auto,
            planner_questions: Questions::Decide,
            implementer_questions: Questions::Decide,
            reviewer_questions: Questions::Ask,
        }
    }

    /// A spec that names a profile and no settings.
    fn bare(profile: &str) -> TaskSpec {
        TaskSpec {
            repo: String::new(),
            base: None,
            profile: Some(profile.into()),
            plan: None,
            implementer: None,
            stages: Vec::new(),
            merge: MergeMode::Manual,
            planner_questions: Questions::Ask,
            implementer_questions: Questions::Ask,
            reviewer_questions: Questions::Decide,
            ..spec()
        }
    }

    #[test]
    fn profiles_are_checked_cleaned_and_replaced_by_name() {
        let mgr = manager();
        let profiles = &mgr.tasks.profiles;
        let mut events = mgr.events().subscribe();
        let saved = profiles.save(&profile()).unwrap();
        assert_eq!(saved.name, "Thorough");
        assert_eq!(saved.base.as_deref(), Some("main"));
        assert_eq!(saved.plan.unwrap().planner.model.as_deref(), Some("opus"));
        let message: serde_json::Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!(message["type"], "task_profiles");
        assert_eq!(message["profiles"][0]["name"], "Thorough");

        let changed = TaskProfile {
            merge: MergeMode::Manual,
            ..profile()
        };
        profiles.save(&changed).unwrap();
        let alpha = TaskProfile {
            name: "alpha".into(),
            ..profile()
        };
        profiles.save(&alpha).unwrap();
        let list = profiles.list();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "alpha", "sorted by name");
        assert_eq!(profiles.get("Thorough").unwrap().merge, MergeMode::Manual);

        for bad in [
            TaskProfile {
                name: " ".into(),
                ..profile()
            },
            TaskProfile {
                repo: Some("relative/path".into()),
                ..profile()
            },
            TaskProfile {
                plan: None,
                ..profile()
            },
            TaskProfile {
                stages: vec![profile().stages[0].clone(); 9],
                ..profile()
            },
        ] {
            assert!(profiles.save(&bad).is_err(), "{bad:?}");
        }
        profiles.delete(" alpha ").unwrap();
        assert!(matches!(
            profiles.delete("alpha"),
            Err(ProfileError::Missing(_))
        ));
        assert_eq!(profiles.list().len(), 1);
    }

    #[test]
    fn tasks_take_a_profiles_settings() {
        let mgr = manager();
        mgr.tasks.profiles.save(&profile()).unwrap();
        let id = create(&mgr, bare("Thorough")).unwrap();
        let task = mgr.tasks.get(id).unwrap();
        assert_eq!(task.repo, spec().repo);
        assert_eq!(task.base.as_deref(), Some("main"));
        assert!(task.planner_implements);
        assert_eq!(task.stages, profile().stages);
        assert_eq!(task.merge, MergeMode::Auto);
        assert_eq!(task.reviewer_questions, Questions::Ask);

        // The task's own repository and base win.
        let own = TaskSpec {
            repo: "~/elsewhere".into(),
            base: Some("dev".into()),
            ..bare("Thorough")
        };
        let task = mgr.tasks.get(create(&mgr, own).unwrap()).unwrap();
        assert_eq!(task.repo, "~/elsewhere");
        assert_eq!(task.base.as_deref(), Some("dev"));

        let error = create(&mgr, bare("Missing")).unwrap_err();
        assert!(error.contains("No task profile"), "{error}");
        let mixed = TaskSpec {
            merge: MergeMode::Auto,
            ..bare("Thorough")
        };
        assert!(create(&mgr, mixed).is_err());

        let without_repo = TaskProfile {
            name: "nowhere".into(),
            repo: None,
            ..profile()
        };
        mgr.tasks.profiles.save(&without_repo).unwrap();
        let error = create(&mgr, bare("nowhere")).unwrap_err();
        assert!(error.contains("repository"), "{error}");
    }

    #[test]
    fn saves_and_loads_profiles() {
        let dir = std::env::temp_dir().join(format!("btmux-profiles-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mgr = manager();
        mgr.tasks.load(dir.join("tasks.json"));
        mgr.tasks.profiles.save(&profile()).unwrap();
        assert!(dir.join(FILE_NAME).exists());
        let other = manager();
        other.tasks.load(dir.join("tasks.json"));
        assert_eq!(other.tasks.profiles.list(), mgr.tasks.profiles.list());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_writes_keep_the_saved_profiles_and_send_no_update() {
        let dir = std::env::temp_dir().join(format!("btmux-profiles-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mgr = manager();
        mgr.tasks.load(dir.join("tasks.json"));
        let profiles = &mgr.tasks.profiles;
        let saved = profiles.save(&profile()).unwrap();
        let mut events = mgr.events().subscribe();
        let tmp = dir.join(FILE_NAME).with_extension("json.tmp");
        std::fs::create_dir(&tmp).unwrap();

        let changed = TaskProfile {
            merge: MergeMode::Manual,
            ..profile()
        };
        assert!(matches!(
            profiles.save(&changed),
            Err(ProfileError::Write(_))
        ));
        assert!(matches!(
            profiles.delete(&saved.name),
            Err(ProfileError::Write(_))
        ));
        assert_eq!(profiles.list(), vec![saved]);
        assert!(matches!(
            events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));

        std::fs::remove_dir(&tmp).unwrap();
        profiles.save(&changed).unwrap();
        assert_eq!(profiles.list()[0].merge, MergeMode::Manual);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
