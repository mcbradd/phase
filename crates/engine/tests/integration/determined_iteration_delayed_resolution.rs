//! Candidate probe for POD-Lab seed 96000013, not a proven minimized replay.
//! The native replay leaves a delayed-sacrifice carrier at Priority, then
//! start_next_turn asserts. The initial two ordinary reducer cases pass.
//! No saved carrier is injected: both triggers originate from the real Oracle
//! text and resolve exclusively through public action boundaries.

use engine::ai_support::AiDecisionContract;
use engine::game::engine::{
    apply_as_current_for_simulation, apply_interaction, apply_verified_ai_priority_pass,
    verified_ai_stack_pass_player,
};
use engine::game::keywords::object_has_effective_keyword_kind;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::types::actions::GameAction;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::KeywordKind;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

// Verbatim frozen MTGJSON AtomicCards Oracle text, verified for the replay.
const ORACLE: &str = "At the beginning of combat on your turn, populate. The token created this way gains haste. Sacrifice it at the beginning of the next end step. (To populate, create a token that's a copy of a creature token you control.)";

#[derive(Clone, Copy, Debug)]
enum Route {
    Reducer,
    Simulation,
    LiveInteraction,
}

#[derive(Clone, Copy, Debug)]
enum Fixture {
    TwoPlayerExisting,
    FourPlayerExisting,
    FourPlayerCast,
}

fn step(runner: &mut GameRunner, route: Route) {
    let action = match &runner.state().waiting_for {
        WaitingFor::Priority { .. } => GameAction::PassPriority,
        WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
            attacks: vec![],
            bands: vec![],
        },
        WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
            assignments: vec![],
        },
        other => panic!("unexpected fixture decision: {other:?}"),
    };
    let result = match route {
        Route::Reducer => runner.act(action),
        Route::Simulation => apply_as_current_for_simulation(runner.state_mut(), action),
        Route::LiveInteraction => {
            // Same boundary router as phase-ai::auto_play, without invoking AI
            // selection: this fixture supplies only pass/empty-combat intent.
            let owner = runner.state().waiting_for.acting_players()[0];
            let contract = AiDecisionContract::issue(runner.state(), owner);
            let actor = contract.authorized_actor;
            if verified_ai_stack_pass_player(runner.state(), &action).is_some() {
                apply_verified_ai_priority_pass(runner.state_mut(), actor, &contract, action)
            } else {
                assert!(contract.permits(runner.state(), actor, &action));
                apply_interaction(runner.state_mut(), actor, owner, action)
            }
        }
    };
    result.expect("fixture action must be legal");
}

fn drive_until(
    runner: &mut GameRunner,
    route: Route,
    boundary: &str,
    reached: impl Fn(&GameRunner) -> bool,
) {
    for _ in 0..64 {
        if reached(runner) {
            return;
        }
        step(runner, route);
    }
    panic!(
        "did not reach {boundary}: phase {:?}, waiting {:?}",
        runner.state().phase,
        runner.state().waiting_for
    );
}

fn tokens(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].is_token)
        .collect()
}

fn settled(runner: &GameRunner) -> bool {
    runner.state().stack.is_empty()
        && runner.state().resolution_stack.is_empty()
        && runner.state().resolving_stack_entry.is_none()
        && runner.state().pending_resolution_completion.is_none()
        && runner.state().pending_cast.is_none()
        && runner.state().pending_replacement.is_none()
        && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
}

fn exercise(start_with_token: bool, route: Route) {
    exercise_fixture(start_with_token, route, Fixture::TwoPlayerExisting);
}

fn exercise_fixture(start_with_token: bool, route: Route, fixture: Fixture) {
    let (count, controller) = match fixture {
        Fixture::TwoPlayerExisting => (2, P0),
        Fixture::FourPlayerExisting | Fixture::FourPlayerCast => (4, PlayerId(2)),
    };
    let mut scenario = match fixture {
        Fixture::TwoPlayerExisting => GameScenario::new(),
        Fixture::FourPlayerExisting | Fixture::FourPlayerCast => {
            GameScenario::new_n_player(count, 96000013)
        }
    };
    scenario.at_phase(Phase::PreCombatMain);
    for seat in 0..count {
        scenario.with_library_top(PlayerId(seat), &["Inert library card"; 8]);
    }
    // Pre-existing enchantment, with its actual printed {1}{R} cost/type.
    let source = scenario
        .add_enchantment_from_oracle(controller, "Determined Iteration", ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        })
        .id();
    let original =
        start_with_token.then(|| scenario.add_creature(controller, "Soldier", 1, 1).id());
    // Keep the board identical across the two four-player fixture variants.
    let lands = if count == 4 {
        vec![
            scenario.add_basic_land(controller, ManaColor::Red),
            scenario.add_basic_land(controller, ManaColor::Red),
        ]
    } else {
        vec![]
    };
    let mut runner = scenario.build();
    if matches!(fixture, Fixture::FourPlayerCast) {
        // Initial-zone staging only: the builder supplies the typed enchantment
        // and real Oracle definitions; no bounce or resolution carrier is injected.
        let state = runner.state_mut();
        engine::game::zones::remove_from_zone(state, source, Zone::Battlefield, controller);
        engine::game::zones::add_to_zone(state, source, Zone::Hand, controller);
        let object = state.objects.get_mut(&source).unwrap();
        object.zone = Zone::Hand;
        object.entered_battlefield_turn = None;
        engine::game::trigger_index::reindex_object_triggers(state, source);
    }
    // ai_commander::build_game_state leaves the GameState defaults intact;
    // load_and_hydrate_decks does not install auto-pass or passing preferences.
    assert!(runner.state().auto_pass.is_empty());
    assert!(runner.state().priority_passing_modes.is_empty());
    if let Some(id) = original {
        // Stage a pre-existing vanilla creature token; populate itself is never
        // simulated by fixture mutation.
        runner.state_mut().objects.get_mut(&id).unwrap().is_token = true;
    }
    assert_eq!(runner.state().active_player, P0);
    if count == 4 {
        drive_until(&mut runner, route, "P2 precombat main", |r| {
            r.state().active_player == controller
                && r.state().phase == Phase::PreCombatMain
                && matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == controller)
        });
    }
    assert_eq!(runner.state().active_player, controller);
    let starting_turn = runner.state().turn_number;
    if matches!(fixture, Fixture::FourPlayerCast) {
        assert_eq!(runner.state().objects[&source].zone, Zone::Hand);
        assert_eq!(
            runner.state().objects[&source].card_types.core_types,
            vec![engine::types::card_type::CoreType::Enchantment]
        );
        // Stage mana already produced by these Mountains. The cast driver pays
        // the printed cost through the actual casting pipeline (CR 601.2h).
        for land in lands {
            runner.state_mut().objects.get_mut(&land).unwrap().tapped = true;
            runner.state_mut().add_mana_to_pool(
                controller,
                ManaUnit::new(ManaType::Red, land, false, vec![]),
            );
        }
        let outcome = runner.cast(source).resolve();
        // CR 608.3a: resolving the enchantment spell enters it as a permanent.
        outcome.assert_zone(&[source], Zone::Battlefield);
        assert_eq!(
            outcome.state().players[usize::from(controller.0)]
                .mana_pool
                .total(),
            0
        );
        assert_eq!(
            runner.state().objects[&source].cast_from_zone,
            Some(Zone::Hand)
        );
        assert_eq!(
            runner.state().objects[&source].entered_battlefield_turn,
            Some(starting_turn)
        );
        assert!(runner.state().objects[&source].mana_spent_to_cast);
        assert_eq!(runner.state().objects[&source].mana_spent_to_cast_amount, 2);
        assert!(settled(&runner));
    }

    drive_until(&mut runner, route, "combat trigger on stack", |r| {
        r.state().phase == Phase::BeginCombat && !r.state().stack.is_empty()
    });
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, source);
    assert!(matches!(
        &runner.state().stack[0].kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    drive_until(&mut runner, route, "populate resolution", |r| {
        r.state().stack.is_empty()
    });
    assert!(
        settled(&runner),
        "combat trigger must finish before priority"
    );
    // CR 701.36a–b: copy the sole creature token, or create nothing if none exists.
    let after_populate = tokens(&runner);
    assert_eq!(after_populate.len(), if start_with_token { 2 } else { 0 });
    let copy = original.map(|id| *after_populate.iter().find(|&&other| other != id).unwrap());
    if let Some(id) = copy {
        assert!(object_has_effective_keyword_kind(
            runner.state(),
            id,
            KeywordKind::Haste
        ));
    }
    // CR 603.7a–b: the resolving combat ability creates a one-shot delayed trigger.
    assert_eq!(runner.state().delayed_triggers.len(), 1);
    drive_until(&mut runner, route, "delayed end-step trigger", |r| {
        r.state().phase == Phase::End && !r.state().stack.is_empty()
    });
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, source);
    assert!(matches!(
        &runner.state().stack[0].kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    drive_until(&mut runner, route, "delayed sacrifice resolution", |r| {
        r.state().stack.is_empty()
    });
    let delayed_settled = settled(&runner);
    eprintln!("fixture={fixture:?} route={route:?} token={start_with_token}: after delayed resolution turn={} phase={:?} stack={} carrier={} frames_empty={} completion={} cast={} replacement={} waiting={:?} tokens={:?}",
        runner.state().turn_number, runner.state().phase, runner.state().stack.len(),
        runner.state().resolving_stack_entry.is_some(), runner.state().resolution_stack.is_empty(),
        runner.state().pending_resolution_completion.is_some(), runner.state().pending_cast.is_some(),
        runner.state().pending_replacement.is_some(),
        runner.state().waiting_for, tokens(&runner));
    // CR 603.7c: sacrifice applies to the created copy, not the original token.
    assert_eq!(tokens(&runner), original.into_iter().collect::<Vec<_>>());
    assert!(runner.state().battlefield.contains(&source));

    // CR 500.2: advance only by passing priority with an empty stack. Keep the
    // production next-turn assertion live so a leaked carrier reproduces the
    // native panic, rather than hiding it behind a test-only settlement assert.
    drive_until(&mut runner, route, "next turn", |r| {
        r.state().turn_number > starting_turn
    });
    // CR 608.2n + CR 117.3b: the resolved ability ceases to exist before priority.
    assert!(
        delayed_settled,
        "delayed trigger left resolution ownership at priority"
    );
    assert_eq!(runner.state().turn_number, starting_turn + 1);
    assert_eq!(
        runner.state().active_player,
        PlayerId((controller.0 + 1) % count)
    );
    assert!(settled(&runner));
}

#[test]
fn determined_iteration_without_creature_token_settles_delayed_resolution() {
    exercise(false, Route::Reducer);
}

#[test]
fn determined_iteration_with_creature_token_settles_delayed_resolution() {
    exercise(true, Route::Reducer);
}

#[test]
fn simulation_without_token_settles_delayed_resolution() {
    exercise(false, Route::Simulation);
}

#[test]
fn simulation_with_token_settles_delayed_resolution() {
    exercise(true, Route::Simulation);
}

#[test]
fn live_interaction_without_token_settles_delayed_resolution() {
    exercise(false, Route::LiveInteraction);
}

#[test]
fn live_interaction_with_token_settles_delayed_resolution() {
    exercise(true, Route::LiveInteraction);
}

#[test]
fn four_player_p2_existing_without_token() {
    exercise_fixture(false, Route::LiveInteraction, Fixture::FourPlayerExisting);
}

#[test]
fn four_player_p2_existing_with_token() {
    exercise_fixture(true, Route::LiveInteraction, Fixture::FourPlayerExisting);
}

#[test]
fn four_player_p2_same_turn_cast_without_token() {
    exercise_fixture(false, Route::LiveInteraction, Fixture::FourPlayerCast);
}

#[test]
fn four_player_p2_same_turn_cast_with_token() {
    exercise_fixture(true, Route::LiveInteraction, Fixture::FourPlayerCast);
}
