//! Light checks (`[sambl light]` or a small expected peak,
//! `checks::Pool::Light`): a check whose every command that runs is light
//! and runs here takes no heavy-job slot, so it runs while a long check
//! holds the slot or waits in the heavy queue, and still waits for memory
//! (the commit floor plus its estimate) and for a reserve. Fake commands
//! only (`echo`, `ping`/`sleep`).

use crate::checks_tests::*;
use crate::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// The machine's memory for a check's memory gate: `free` GiB of commit
/// free under a 40 GiB limit, 8 GiB of RAM free.
fn memory_probe(daemon: &mut Daemon, free: &Arc<AtomicU64>) {
    let free = Arc::clone(free);
    daemon.set_memory_status_probe(move || {
        Some(sambl_natives::memory::MemoryStatus {
            total_ram: 14 << 30,
            commit_limit: 40 << 30,
            commit_free: free.load(Ordering::SeqCst) << 30,
            ram_free: 8 << 30,
        })
    });
}

#[test]
fn a_light_only_check_runs_while_a_long_check_holds_the_slot() {
    let dir = Dir::new("light-slot");
    let root = dir.0.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
    let run = plan(&mut daemon, &root, TestingSettings::default());
    write_commands(
        &mut daemon,
        &run,
        TestCommands {
            change_only: vec!["[sambl light] echo listed-fmt".into()],
            affected: vec!["echo listed-suite".into()],
            ..TestCommands::default()
        },
    );
    let mut attempts = Vec::new();
    for title in ["suite", "fmt", "build", "mixed", "listed", "given"] {
        attempts.push(named_attempt(
            &mut daemon,
            &run,
            title,
            &format!("agent-{title}"),
        ));
    }
    let start_as = |daemon: &mut Daemon, index: usize, level, commands: &[&str]| {
        let (attempt, agent) = &attempts[index];
        start(daemon, &run, attempt, agent, level, commands, None).unwrap()
    };
    daemon.serving = true;

    // A long check holds the one heavy-job slot.
    let holder = start_as(&mut daemon, 0, None, &[UNTIL_CANCELLED]);
    assert_eq!(holder.waiting_for, None);
    assert_eq!(holder.no_slot, None);

    // fmt and the leak gate only: they run at once, without the slot.
    let light = start_as(
        &mut daemon,
        1,
        None,
        &["[sambl light] echo fmt-ok", "[sambl light] echo leak-ok"],
    );
    assert_eq!(light.waiting_for, None);
    let why = light.no_slot.clone().expect("runs without a slot");
    assert_eq!(
        why,
        "its 2 commands that run are all light ([sambl light]): it takes no heavy-job slot and only waits for memory"
    );
    assert!(light.commands.iter().all(|step| step.light));
    settle_until(&mut daemon, "the light check", |daemon| {
        check_of(daemon, &light.id).status.finished()
    });
    let ran = check_of(&daemon, &light.id);
    assert_eq!(ran.status, CheckState::Pass, "{}", log_of(&ran));
    let log = log_of(&ran);
    assert!(log.contains(&format!("# {why}\n")), "{log}");
    assert!(log.contains("fmt-ok") && log.contains("leak-ok"), "{log}");
    assert!(!log.contains("queued"), "{log}");
    // ...while the long one still holds the slot.
    assert_eq!(check_of(&daemon, &holder.id).status, CheckState::Running);
    assert!(daemon.checks.running_any());

    // A heavy check still waits for the slot, named as before.
    let heavy = start_as(&mut daemon, 2, None, &["echo heavy"]);
    let holder_text = heavy.waiting_for.clone().expect("waits for the slot");
    assert!(
        holder_text.starts_with(&format!(
            "the heavy-job slot of this PC (max_heavy_jobs 1) is in use ({}: stage 'suite' (",
            holder.id
        )),
        "{holder_text}"
    );
    assert_eq!(heavy.no_slot, None);
    // A mixed check takes the slot as a whole, light part included.
    let mixed = start_as(
        &mut daemon,
        3,
        None,
        &["[sambl light] echo mixed-fmt", "echo mixed-build"],
    );
    assert!(mixed.waiting_for.is_some());
    assert_eq!(mixed.no_slot, None);
    let snapshot = daemon.snapshot().unwrap();
    let wait = snapshot
        .stage_waits
        .iter()
        .find(|wait| Some(&wait.stage_id) == mixed.stage_id.as_ref())
        .expect("the mixed check's stage waits");
    assert!(
        wait.wait_reason.starts_with(&format!(
            "check {} is queued: the heavy-job slot of this PC (max_heavy_jobs 1) is in use ({}: ",
            mixed.id, holder.id
        )),
        "{}",
        wait.wait_reason
    );

    // The mark comes from the test-commands entry: at a level, and for the
    // same bare command given with --commands.
    let listed = start_as(&mut daemon, 4, Some(TestLevel::ChangeOnly), &[]);
    assert_eq!(listed.commands.len(), 1);
    assert!(listed.commands[0].light);
    assert_eq!(listed.waiting_for, None);
    assert_eq!(
        listed.no_slot.as_deref(),
        Some("its one command that runs is light ([sambl light]): it takes no heavy-job slot and only waits for memory")
    );
    let given = start_as(&mut daemon, 5, None, &["echo listed-fmt"]);
    assert!(given.commands[0].light);
    assert_eq!(given.waiting_for, None);
    settle_until(&mut daemon, "the listed light checks", |daemon| {
        [&listed.id, &given.id]
            .iter()
            .all(|id| check_of(daemon, id).status == CheckState::Pass)
    });
    // The affected level is not light only: it waits for the slot.
    let (attempt, agent) = &attempts[4];
    let affected = start(
        &mut daemon,
        &run,
        attempt,
        agent,
        Some(TestLevel::Affected),
        &[],
        None,
    )
    .unwrap();
    assert!(affected.waiting_for.is_some());
    assert_eq!(affected.no_slot, None);

    // The long check ends: the waiting ones run in turn.
    daemon.cancel_check(&holder.id, None).unwrap();
    settle_until(&mut daemon, "every check", |daemon| {
        [&holder.id, &heavy.id, &mixed.id, &affected.id]
            .iter()
            .all(|id| check_of(daemon, id).status.finished())
    });
    for id in [&heavy.id, &mixed.id, &affected.id] {
        let check = check_of(&daemon, id);
        assert_eq!(check.status, CheckState::Pass, "{}", log_of(&check));
        assert!(log_of(&check).contains("# heavy-job slot free: starting"));
    }
    assert!(!daemon.checks.running_any());
}

#[test]
fn light_checks_still_wait_for_memory_at_the_commit_floor() {
    let dir = Dir::new("light-memory");
    let root = dir.0.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
    // The setting is for heavy work: it does not raise a light estimate.
    let mut settings = daemon.journal.global_settings().unwrap();
    settings.check_memory_estimate_mb = Some(4096);
    daemon.execute(Command::SettingsSet { settings }).unwrap();
    let free = Arc::new(AtomicU64::new(8));
    memory_probe(&mut daemon, &free);
    daemon.memory.settle = Some(Duration::from_millis(300));
    let run = plan(&mut daemon, &root, TestingSettings::default());
    let (suite, agent_s) = named_attempt(&mut daemon, &run, "suite", "agent-s");
    let (first, agent_1) = named_attempt(&mut daemon, &run, "fmt", "agent-1");
    let (second, agent_2) = named_attempt(&mut daemon, &run, "lint", "agent-2");
    daemon.serving = true;

    let holder = start(
        &mut daemon,
        &run,
        &suite,
        &agent_s,
        None,
        &[UNTIL_CANCELLED],
        None,
    )
    .unwrap();
    assert_eq!(holder.waiting_for, None);

    // 2 GiB free, 1.5 GiB commit floor + 1 GiB for a marked command of no
    // history, and the long check may free some: the light check waits for
    // memory though it needs no slot.
    free.store(2, Ordering::SeqCst);
    let held = start(
        &mut daemon,
        &run,
        &first,
        &agent_1,
        None,
        &["[sambl light] echo first-light"],
        None,
    )
    .unwrap();
    let reason = held.waiting_for.clone().expect("held for memory");
    assert_eq!(
        reason,
        "waiting: memory, 2.0 GiB free, 2.5 GiB needed (1.5 GiB commit floor + 1.0 GiB for a light check); it starts by itself once that is free"
    );
    assert!(held.no_slot.is_some());
    assert!(log_of(&held).contains(&format!("# queued: {reason}\n")));
    // A second one waits on its own memory, not in turn behind the first
    // and not for a slot.
    let other = start(
        &mut daemon,
        &run,
        &second,
        &agent_2,
        None,
        &["[sambl light] echo second-light"],
        None,
    )
    .unwrap();
    assert_eq!(other.waiting_for, Some(reason.clone()));
    for _ in 0..3 {
        daemon.apply_check_results().unwrap();
    }
    for id in [&held.id, &other.id] {
        assert_eq!(check_of(&daemon, id).waiting_for, Some(reason.clone()));
    }
    let snapshot = daemon.snapshot().unwrap();
    let wait = snapshot
        .stage_waits
        .iter()
        .find(|wait| Some(&wait.stage_id) == held.stage_id.as_ref())
        .expect("the held check's stage waits");
    assert_eq!(
        wait.wait_reason,
        format!("check {} is queued: {reason}; it starts by itself", held.id)
    );

    // Memory free: both run, the long check still holding the slot.
    free.store(16, Ordering::SeqCst);
    settle_until(&mut daemon, "the light checks", |daemon| {
        [&held.id, &other.id]
            .iter()
            .all(|id| check_of(daemon, id).status.finished())
    });
    for id in [&held.id, &other.id] {
        let check = check_of(&daemon, id);
        assert_eq!(check.status, CheckState::Pass, "{}", log_of(&check));
        assert_eq!(check.waiting_for, None);
        assert!(log_of(&check)
            .contains("# memory free: starting (light commands only, no heavy-job slot)"));
    }
    assert_eq!(check_of(&daemon, &holder.id).status, CheckState::Running);
    daemon.cancel_check(&holder.id, None).unwrap();
    settle_until(&mut daemon, "the long check", |daemon| {
        check_of(daemon, &holder.id).status.finished()
    });
}

/// run-405641's queue with a check waiting for memory: a light check passes
/// no one in it (it takes no slot), runs while that check waits, runs on
/// once that check holds the reserve, and still waits for its own memory.
/// A new light check does not pass the reserve: it never takes the memory
/// the reserve's check waits for.
#[test]
fn a_light_check_runs_beside_the_heavy_queue_and_its_reserve_and_still_waits_for_memory() {
    let dir = Dir::new("light-reserve");
    let root = dir.0.join("root");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
    let mut settings = daemon.journal.global_settings().unwrap();
    settings.check_reserve_minutes = Some(5);
    daemon.execute(Command::SettingsSet { settings }).unwrap();
    let free = Arc::new(AtomicU64::new(4));
    memory_probe(&mut daemon, &free);
    // The reserve counts awake time: this clock only moves when told.
    let clock = Arc::new(AtomicU64::new(1_000_000));
    daemon.checks.awake = {
        let clock = Arc::clone(&clock);
        crate::awake::AwakeClock::fake(move || clock.load(Ordering::SeqCst))
    };
    daemon.memory.settle = Some(Duration::ZERO);
    let run = plan(&mut daemon, &root, TestingSettings::default());
    const BIG: &str = "echo big";
    daemon.record_command_peak(&run.id, BIG, 3276 << 20);
    let mut workers = ["big", "fmt", "lint", "leak"]
        .iter()
        .enumerate()
        .map(|(at, title)| named_attempt(&mut daemon, &run, title, &format!("agent-{at}")))
        .collect::<Vec<_>>()
        .into_iter();
    let mut next = || workers.next().unwrap();
    daemon.serving = true;
    let mut check = |daemon: &mut Daemon, commands: &[&str]| {
        let (attempt, agent) = next();
        start(daemon, &run, &attempt, &agent, None, commands, None).unwrap()
    };

    // 4 GiB free: the big check waits for memory with the slot free.
    let big = check(&mut daemon, &[BIG]);
    let big_wait = big.waiting_for.clone().expect("waits for memory");
    assert_eq!(
        big_wait,
        "waiting: memory, 4.0 GiB free, 6.0 GiB needed (2.0 GiB heavy floor + 4.0 GiB for a check); it starts by itself once that is free"
    );
    // A light check fits the commit floor + 1 GiB: it runs at once, beside
    // the queue (no slot, no "ahead of" pass), and the big one keeps its
    // place and its own memory reason.
    let long = format!("[sambl light] {UNTIL_CANCELLED}");
    let running = check(&mut daemon, &[long.as_str()]);
    assert_eq!(running.waiting_for, None);
    assert!(running.no_slot.is_some());
    daemon.apply_check_results().unwrap();
    let log = log_of(&check_of(&daemon, &running.id));
    assert!(!log.contains("ahead of") && !log.contains("queue"), "{log}");
    assert_eq!(
        check_of(&daemon, &big.id).waiting_for,
        Some(big_wait.clone())
    );

    // Memory admission still applies: 2 GiB free is short of the commit
    // floor + 1 GiB, so a second light check waits for its memory.
    free.store(2, Ordering::SeqCst);
    let short = check(&mut daemon, &["[sambl light] echo lint-ok"]);
    let short_wait = short.waiting_for.clone().expect("held for memory");
    assert_eq!(
        short_wait,
        "waiting: memory, 2.0 GiB free, 2.5 GiB needed (1.5 GiB commit floor + 1.0 GiB for a light check); it starts by itself once that is free"
    );

    // Five minutes (awake): the big one holds the reserve. The running
    // light check runs on; the held one and a new one, which would fit
    // now, wait behind it.
    clock.fetch_add(5 * 60_000, Ordering::SeqCst);
    free.store(4, Ordering::SeqCst);
    daemon.apply_check_results().unwrap();
    let reserved = check_of(&daemon, &big.id).waiting_for.unwrap();
    let since = reserved
        .strip_prefix(&format!("{big_wait}; reserved since "))
        .and_then(|rest| rest.strip_suffix(" UTC, no new checks pass it"))
        .unwrap_or_else(|| panic!("{reserved}"))
        .to_string();
    let behind = format!(
        "waiting: the reserve of {}, which waits for memory: reserved since {since} UTC, no new check passes it until it starts",
        big.id
    );
    let later = check(&mut daemon, &["[sambl light] echo leak-ok"]);
    for _ in 0..3 {
        daemon.apply_check_results().unwrap();
    }
    for waiting in [&short, &later] {
        let now = check_of(&daemon, &waiting.id);
        assert_eq!(now.waiting_for, Some(behind.clone()), "{}", log_of(&now));
        assert!(now.results.is_empty());
    }
    assert_eq!(
        check_of(&daemon, &running.id).status,
        CheckState::Running,
        "a started light check runs on"
    );

    // Memory frees: the big one starts, then the light ones on their own.
    free.store(16, Ordering::SeqCst);
    settle_until(&mut daemon, "the waiting checks", |daemon| {
        [&big, &short, &later]
            .iter()
            .all(|check| check_of(daemon, &check.id).status.finished())
    });
    for ran in [&big, &short, &later] {
        let ran = check_of(&daemon, &ran.id);
        assert_eq!(ran.status, CheckState::Pass, "{}", log_of(&ran));
        assert_eq!(ran.waiting_for, None);
    }
    daemon.cancel_check(&running.id, None).unwrap();
    settle_until(&mut daemon, "the long light check", |daemon| {
        check_of(daemon, &running.id).status.finished()
    });
}
