//! Temporary, opt-in evidence for a native decision-boundary panic.
//! No writes on normal decisions; this is not an exact AI replay checkpoint.
//! Set PODLAB_CAPTURE_DIR before process startup. PODLAB_CAPTURE_MIN_TURN
//! defaults to 40; an invalid value disables capture. Settings are cached once.
//! Use PODLAB_CAPTURE_MIN_TURN=0 for the first capture: a panic's projected
//! search turn may be later than the real predecision turn used by this filter.

use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use engine::types::actions::GameAction;
use engine::types::game_state::{GameState, PersistedGameState};
use engine::types::player::PlayerId;
use serde::Serialize;

use crate::config::{AiConfig, ExecutionMode};

struct CaptureOptions {
    directory: PathBuf,
    min_turn: u32,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    Contract,
    Selection,
    ValidationRouter,
    Application,
}

pub(crate) struct PanicCapture<'a> {
    directory: &'a Path,
    state: Option<Box<GameState>>,
    config: AiConfig,
    owner: PlayerId,
    actor: PlayerId,
    pub(crate) stage: Stage,
    pub(crate) action: Option<GameAction>,
}

impl PanicCapture<'_> {
    pub(crate) fn begin(
        state: &GameState,
        config: &AiConfig,
        owner: PlayerId,
        actor: PlayerId,
    ) -> Option<Self> {
        static OPTIONS: OnceLock<Option<CaptureOptions>> = OnceLock::new();
        let options = OPTIONS
            .get_or_init(|| {
                let directory = std::env::var_os("PODLAB_CAPTURE_DIR")
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from)?;
                let min_turn = match std::env::var("PODLAB_CAPTURE_MIN_TURN") {
                    Ok(value) => value.parse().ok()?,
                    Err(std::env::VarError::NotPresent) => 40,
                    Err(std::env::VarError::NotUnicode(_)) => return None,
                };
                Some(CaptureOptions {
                    directory,
                    min_turn,
                })
            })
            .as_ref()?;
        if state.turn_number < options.min_turn {
            return None;
        }
        Some(Self {
            directory: &options.directory,
            state: Some(Box::new(state.clone())),
            config: config.clone(),
            owner,
            actor,
            stage: Stage::Contract,
            action: None,
        })
    }

    fn write_capture(&mut self) -> io::Result<()> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let directory = self
            .directory
            .join(format!("{}-{stamp}", std::process::id()));
        fs::create_dir_all(&directory)?;
        // Write the stage first, so state serialization failure cannot erase
        // the only evidence distinguishing selection from issued application.
        let metadata = serde_json::json!({
            "schema": 1,
            "checkpoint_kind": "diagnostic_predecision_state_not_exact_ai_replay",
            "limitations": "AI caller RNG and AiSession are not captured; restore normalizes state and may rotate capabilities. No red replay is claimed.",
            "measurement_seed": match self.config.execution_mode {
                ExecutionMode::Measurement { seed } => Some(seed),
                ExecutionMode::Interactive => None,
            },
            "turn": self.state.as_ref().map(|state| state.turn_number),
            "state_revision": self.state.as_ref().map(|state| state.state_revision),
            "stage": self.stage,
            "semantic_owner": self.owner,
            "authenticated_actor": self.actor,
            "selected_action": self.action,
            "config_debug": format!("{:?}", self.config),
        });
        write_json(directory.join("boundary.json"), &metadata)?;
        if let Some(mut snapshot) = self.state.take() {
            snapshot.capture_rng_word_pos();
            #[derive(Serialize)]
            struct Saved {
                #[serde(rename = "gameState")]
                game_state: PersistedGameState,
            }
            write_json(
                directory.join("predecision.json"),
                &Saved {
                    game_state: PersistedGameState::capture(*snapshot),
                },
            )?;
        }
        Ok(())
    }
}

fn write_json(path: PathBuf, value: &impl Serialize) -> io::Result<()> {
    let mut writer = BufWriter::new(File::create_new(path)?);
    serde_json::to_writer(&mut writer, value).map_err(io::Error::other)?;
    writer.flush()
}

impl Drop for PanicCapture<'_> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        // Never replace the original unwind with a diagnostic I/O or serde
        // panic. Do not install a hook or intercept the driver's panic policy.
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| {
            if let Err(error) = self.write_capture() {
                eprintln!("panic capture incomplete: {error}");
            }
        })) {
            // Even an arbitrary captured panic payload may panic on drop.
            std::mem::forget(payload);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::RngCore;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    // No tempfile dev-dependency exists in phase-ai. Own a uniquely created
    // directory instead; no process environment or panic hook is modified.
    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "phase-panic-capture-{}-{stamp}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn guard(directory: &Path, state: GameState) -> PanicCapture<'_> {
        PanicCapture {
            directory,
            state: Some(Box::new(state)),
            config: AiConfig::default().into_measurement(42),
            owner: PlayerId(0),
            actor: PlayerId(1),
            stage: Stage::Application,
            action: Some(GameAction::PassPriority),
        }
    }

    #[test]
    fn normal_drop_writes_nothing() {
        let directory = TestDirectory::new();
        drop(guard(&directory.0, GameState::new_two_player(42)));
        assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 0);
    }

    #[test]
    fn panic_writes_boundary_and_state_without_replacing_payload() {
        let directory = TestDirectory::new();
        let mut state = GameState::new_two_player(42);
        // The serialized snapshot must capture the live engine RNG position,
        // not just copy the last persisted high-water mark.
        state.rng.next_u64();
        let mut expected = state.clone();
        expected.capture_rng_word_pos();
        let expected = serde_json::to_value(PersistedGameState::capture(expected)).unwrap();
        let original = Arc::new("original decision panic".to_owned());
        let payload = catch_unwind(AssertUnwindSafe(|| {
            let _capture = guard(&directory.0, state);
            std::panic::panic_any(Arc::clone(&original));
        }))
        .expect_err("forced panic must propagate");
        let retained = payload.downcast::<Arc<String>>().unwrap();
        assert!(Arc::ptr_eq(&original, &retained));

        let captures: Vec<_> = fs::read_dir(&directory.0)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(captures.len(), 1);
        let boundary: serde_json::Value =
            serde_json::from_slice(&fs::read(captures[0].join("boundary.json")).unwrap()).unwrap();
        assert_eq!(boundary["stage"], "application");
        assert_eq!(boundary["semantic_owner"], serde_json::json!(PlayerId(0)));
        assert_eq!(
            boundary["authenticated_actor"],
            serde_json::json!(PlayerId(1))
        );
        assert_eq!(
            boundary["selected_action"],
            serde_json::json!(GameAction::PassPriority)
        );
        assert_eq!(boundary["measurement_seed"], 42);
        assert_eq!(
            boundary["config_debug"],
            format!("{:?}", AiConfig::default().into_measurement(42))
        );
        assert_eq!(
            boundary["checkpoint_kind"],
            "diagnostic_predecision_state_not_exact_ai_replay"
        );
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(captures[0].join("predecision.json")).unwrap())
                .unwrap();
        assert_eq!(saved["gameState"], expected);
    }

    #[test]
    fn io_failure_does_not_replace_original_panic() {
        let directory = TestDirectory::new();
        let blocked = directory.0.join("not-a-directory");
        fs::write(&blocked, b"retain me").unwrap();
        let original = Arc::new("original apply panic".to_owned());
        let payload = catch_unwind(AssertUnwindSafe(|| {
            let _capture = guard(&blocked, GameState::new_two_player(42));
            std::panic::panic_any(Arc::clone(&original));
        }))
        .expect_err("I/O failure must not swallow original panic");
        let retained = payload.downcast::<Arc<String>>().unwrap();
        assert!(Arc::ptr_eq(&original, &retained));
        assert_eq!(fs::read(&blocked).unwrap(), b"retain me");
        assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
    }
}
