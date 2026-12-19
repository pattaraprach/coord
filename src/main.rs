//! Local CLI and MCP host. The intake crate owns validation, transactions and all decisions.
mod api_dto;
mod bus_api;
mod contracts;
mod host_allowlist;
mod http_server;
mod mcp;
mod owner;
mod paths;
mod staff_server;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::{self, IsTerminal as _, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command as ClapCommand, value_parser};

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<ExitCode> {
    let argv = with_default_db(
        std::env::args_os(),
        |name| std::env::var(name).ok(),
        is_readable_file,
    )?;
    let matches = build_cli().get_matches_from(argv);
    let db = req_str(&matches, "db")?;
    let (name, sub) = matches
        .subcommand()
        .ok_or_else(|| io::Error::other("missing subcommand"))?;
    match name {
        "mcp" => run_mcp(db, sub).await,
        "watch" => run_watch(db, sub).await,
        "serve" => run_serve(db, sub).await,
        "run" => run_unified(db, sub).await,
        "serve-staff" => run_serve_staff(db, sub).await,
        "feedback" => run_feedback(db, sub).await,
        "boot-packet" => run_boot_packet(db, sub).await,
        "export-contracts" => run_export_contracts(sub),
        _ => write_reply(&dispatch_command(db, name, sub).await?),
    }
}

const UNIT_COMMANDS: &[(&str, &str)] = &[
    ("admin", "Apply an administrative action from JSON on stdin"),
    ("placement", "Evaluate host placement from JSON on stdin"),
    ("check-brief", "Validate a worker brief from JSON on stdin"),
    ("launchd-plist", "Render a launchd plist from JSON on stdin"),
    ("rotation", "Show coordinator rotation state"),
    ("suggest", "Record suggestions from JSON on stdin"),
    ("sync", "Commit a normalized source page from JSON on stdin"),
    ("board", "Read the owner board view"),
    ("status", "Read monitor status observations"),
    ("capture", "Capture a JSON source event from stdin"),
    ("resolve", "Apply a disposition change from JSON on stdin"),
    (
        "review",
        "Record an owner review assessment from JSON on stdin",
    ),
    (
        "track",
        "Track a waiting item, link, decision, or observation",
    ),
    ("inbox", "Read a snapshot of all captured work"),
];

const PASSTHROUGH_COMMANDS: &[(&str, &str)] = &[
    ("work", "Manage workboard items"),
    ("oq", "Manage open owner questions"),
    ("followup", "Manage follow-up links"),
    ("study", "Manage research, audits, and architecture plans"),
];

/// Database the VPS service uses. A shell that never sourced `/etc/coord.env` still finds it.
const SYSTEM_DB_PATH: &str = "/var/lib/coord/coord.sqlite";

/// Insert the default database when the first argument is a subcommand name, so
/// `coord work ls` runs as `coord "$COORD_DB" work ls`. `COORD_DB` wins, then
/// `COORD_DATA_DIR`, then [`SYSTEM_DB_PATH`] when `readable` says it can be opened, then the
/// platform default from [`paths::default_db_path`]. An explicit `DB` or `_` is kept.
fn with_default_db(
    argv: impl IntoIterator<Item = OsString>,
    lookup_env: impl Fn(&str) -> Option<String>,
    readable: impl Fn(&Path) -> bool,
) -> io::Result<Vec<OsString>> {
    let mut argv: Vec<OsString> = argv.into_iter().collect();
    let first_subcommand = argv
        .get(1)
        .and_then(|arg| arg.to_str())
        .filter(|arg| build_cli().find_subcommand(arg).is_some());
    if let Some(subcommand) = first_subcommand {
        if subcommand == "export-contracts" {
            argv.insert(1, OsString::from("_"));
            return Ok(argv);
        }
        let set = |name: &str| lookup_env(name).is_some_and(|v| !v.trim().is_empty());
        let system = Path::new(SYSTEM_DB_PATH);
        let db = if !set("COORD_DB") && !set("COORD_DATA_DIR") && readable(system) {
            system.to_path_buf()
        } else {
            paths::default_db_path_with(lookup_env)
                .ok_or_else(|| io::Error::other("no database path: pass DB or set COORD_DB"))?
        };
        argv.insert(1, db.into_os_string());
    }
    Ok(argv)
}

fn is_readable_file(path: &Path) -> bool {
    std::fs::File::open(path).is_ok_and(|file| file.metadata().is_ok_and(|meta| meta.is_file()))
}

fn build_cli() -> ClapCommand {
    ClapCommand::new("coord")
        .about("Local CLI and MCP host for Coord")
        .subcommand_required(true)
        .arg(
            Arg::new("db")
                .value_name("DB")
                .required(true)
                .help("Path to the database file, or `_` for stateless commands"),
        )
        .subcommands(
            UNIT_COMMANDS
                .iter()
                .map(|&(n, a)| ClapCommand::new(n).about(a)),
        )
        .subcommands(
            PASSTHROUGH_COMMANDS
                .iter()
                .map(|&(n, a)| ClapCommand::new(n).about(a).arg(passthrough_arg())),
        )
        .subcommands(arg_subcommands())
}

fn arg_subcommands() -> Vec<ClapCommand> {
    vec![
        mcp_subcommand(),
        watch_subcommand(),
        serve_subcommand(),
        run_subcommand(),
        backup_subcommand(),
        serve_staff_subcommand(),
        staff_copy_subcommand(),
        briefing_subcommand(),
        ci_journey_subcommand(),
        ledger_subcommand(),
        ledger_relay_subcommand(),
        pr_owner_subcommand(),
        pr_watch_subcommand(),
        coordinator_subcommand(),
        playbook_subcommand(),
        train_subcommand(),
        boot_packet_subcommand(),
        checkpoint_subcommand(),
        accept_subcommand(),
        handoff_subcommand(),
        export_contracts_subcommand(),
        ClapCommand::new("feedback")
            .about("Run native coord-feedback operations")
            .arg(flag_path("monitor-json"))
            .arg(passthrough_arg()),
        check_rules_subcommand(),
        opt_ts_cmd("dispatch", "Dispatch work assignments from JSON on stdin"),
        opt_ts_cmd("ci-health", "Evaluate CI health from JSON on stdin"),
        req_ts_cmd("tick", "Refresh due-check snapshots at Unix time"),
        req_ts_cmd("waits", "Inspect waiting items and due checks at Unix time"),
        ClapCommand::new("inspect")
            .about("Inspect one receipt and the revisions it affected")
            .arg(i64_arg("id", "RECEIPT").required(true)),
        ClapCommand::new("migrate-legacy")
            .about("Import legacy work databases into the store")
            .arg(Arg::new("project").value_name("PROJECT")),
        ClapCommand::new("observe-hosts")
            .about("Observe configured worker and CI hosts")
            .arg(flag_path("prior")),
        ClapCommand::new("gh-sync")
            .about("Synchronize GitHub workboard state for a repository")
            .arg(Arg::new("repo").value_name("OWNER/REPO").required(true)),
        ClapCommand::new("gh-deployed")
            .about("Record a deployed GitHub commit for a repository")
            .arg(Arg::new("repo").value_name("OWNER/REPO").required(true))
            .arg(Arg::new("sha").value_name("SHA").required(true)),
    ]
}

fn mcp_subcommand() -> ClapCommand {
    ClapCommand::new("mcp")
        .about("Run the MCP stdio server")
        .arg(
            Arg::new("attempt")
                .long("attempt")
                .num_args(3)
                .value_names(["WORKER", "ATTEMPT", "GENERATION"])
                .allow_negative_numbers(true),
        )
        .arg(Arg::new("reporter").long("reporter").value_name("WORKER"))
        .arg(
            Arg::new("coordinator")
                .long("coordinator")
                .num_args(1..=2)
                .value_names(["SESSION", "GENERATION"])
                .help("Coordinator binding; omit GENERATION for board workflows without a handoff term")
                .allow_negative_numbers(true),
        )
        .group(ArgGroup::new("binding").args(["attempt", "reporter", "coordinator"]))
}

fn watch_subcommand() -> ClapCommand {
    ClapCommand::new("watch")
        .about("Run the native monitor loop")
        .arg(
            Arg::new("repo")
                .long("repo")
                .value_name("OWNER/REPO")
                .required(true),
        )
        .arg(
            Arg::new("interval")
                .long("interval")
                .value_name("SECONDS")
                .value_parser(value_parser!(u64))
                .default_value("60"),
        )
        .arg(Arg::new("once").long("once").action(ArgAction::SetTrue))
        .arg(
            Arg::new("max-cycles")
                .long("max-cycles")
                .value_name("N")
                .value_parser(value_parser!(usize)),
        )
        .arg(flag_path("monitor-json"))
        .arg(flag_path("waiting-tsv"))
        .arg(flag_path("staff-snapshot"))
}

fn serve_subcommand() -> ClapCommand {
    ClapCommand::new("serve")
        .about("Run the loopback HTTP owner server")
        .arg(
            Arg::new("port")
                .long("port")
                .value_parser(value_parser!(u16))
                .default_value("7840"),
        )
        .arg(
            Arg::new("bind")
                .long("bind")
                .value_name("ADDR")
                .default_value(http_server::DEFAULT_BIND),
        )
        .arg(flag_path("monitor-json"))
        .arg(flag_path("owner-key-file"))
        .arg(flag_path("board-html"))
        .arg(allow_host_arg())
}

fn run_subcommand() -> ClapCommand {
    ClapCommand::new("run")
        .about("Run both the owner HTTP server and monitor watch loop in one runtime")
        .arg(
            Arg::new("port")
                .long("port")
                .value_parser(value_parser!(u16))
                .default_value("7840"),
        )
        .arg(
            Arg::new("bind")
                .long("bind")
                .value_name("ADDR")
                .default_value(http_server::DEFAULT_BIND),
        )
        .arg(flag_path("board-html"))
        .arg(flag_path("owner-key-file"))
        .arg(allow_host_arg())
        .arg(
            Arg::new("interval")
                .long("interval")
                .value_name("SECONDS")
                .value_parser(value_parser!(u64))
                .default_value("60"),
        )
        .arg(flag_path("monitor-json"))
        .arg(flag_path("waiting-tsv"))
        .arg(flag_path("staff-snapshot"))
        .arg(Arg::new("repo").long("repo").value_name("OWNER/REPO"))
}

fn backup_subcommand() -> ClapCommand {
    ClapCommand::new("backup")
        .about("Create a verified online SQLite backup via VACUUM INTO")
        .arg(Arg::new("dest").value_name("DEST").required(true))
}

fn serve_staff_subcommand() -> ClapCommand {
    ClapCommand::new("serve-staff")
        .about("Run the isolated read-only Staff Status HTTP server")
        .arg(
            Arg::new("port")
                .long("port")
                .value_parser(value_parser!(u16))
                .default_value("7841"),
        )
        .arg(
            Arg::new("bind")
                .long("bind")
                .value_name("ADDR")
                .default_value("127.0.0.1"),
        )
        .arg(allow_host_arg())
        .arg(flag_path("staff-snapshot"))
}

fn staff_copy_subcommand() -> ClapCommand {
    ClapCommand::new("staff-copy")
        .about("Manage cached plain-English staff status titles and updates")
        .subcommand_required(true)
        .subcommand(
            ClapCommand::new("set")
                .about("Set sanitized plain-English title and latest update for a task")
                .arg(
                    Arg::new("task-id")
                        .value_name("TASK_ID")
                        .required(true)
                        .help("Tracker task ID (for example W1526)"),
                )
                .arg(
                    Arg::new("title")
                        .long("title")
                        .value_name("TITLE")
                        .required(true)
                        .help("Plain-English staff title"),
                )
                .arg(
                    Arg::new("update")
                        .long("update")
                        .value_name("UPDATE")
                        .required(true)
                        .help("Plain-English latest update blurb"),
                ),
        )
        .subcommand(ClapCommand::new("list").about("List cached plain-English staff status copy"))
}

fn briefing_subcommand() -> ClapCommand {
    ClapCommand::new("briefing")
        .about("Publish, mark missed, or list scheduled owner summary briefings")
        .subcommand_required(true)
        .subcommand(
            ClapCommand::new("publish")
                .about("Publish one owner summary edition from --file or stdin JSON")
                .arg(opt_str_flag("slot", "06:00|12:00|21:00"))
                .arg(opt_str_flag("date", "YYYY-MM-DD"))
                .arg(opt_str_flag("project", "PROJECT"))
                .arg(flag_path("file")),
        )
        .subcommand(
            ClapCommand::new("miss")
                .about("Record a missed scheduled owner summary slot with a reason")
                .arg(opt_str_flag("date", "YYYY-MM-DD").required(true))
                .arg(opt_str_flag("slot", "06:00|12:00|21:00").required(true))
                .arg(opt_str_flag("reason", "REASON").required(true))
                .arg(opt_str_flag("project", "PROJECT")),
        )
        .subcommand(
            ClapCommand::new("list")
                .about("List owner summary editions for a day or recent archive")
                .arg(opt_str_flag("date", "YYYY-MM-DD"))
                .arg(
                    Arg::new("limit")
                        .long("limit")
                        .value_name("N")
                        .value_parser(value_parser!(usize)),
                )
                .arg(opt_str_flag("project", "PROJECT")),
        )
}

fn ci_journey_subcommand() -> ClapCommand {
    ClapCommand::new("ci-journey")
        .about("Record, import, and query CI Journey budget readings and journal notes in SQLite")
        .subcommand_required(true)
        .subcommand(
            ClapCommand::new("reading")
                .about("Manage CI budget readings")
                .subcommand_required(true)
                .subcommand(
                    ClapCommand::new("add")
                        .about("Record or update one CI budget reading")
                        .arg(opt_str_flag("end", "ISO").required(true))
                        .arg(opt_i64_flag("minutes", "N").required(true))
                        .arg(opt_i64_flag("merged", "N").required(true))
                        .arg(opt_f64_flag("cancelled", "PCT").required(true))
                        .arg(opt_f64_flag("queue", "MIN").required(true))
                        .arg(opt_i64_flag("per-merge", "N"))
                        .arg(opt_str_flag("status", "OK|RED"))
                        .arg(opt_str_flag("project", "PROJECT")),
                ),
        )
        .subcommand(
            ClapCommand::new("note")
                .about("Manage CI journey journal notes")
                .subcommand_required(true)
                .subcommand(
                    ClapCommand::new("add")
                        .about("Add or update one structured CI journey note")
                        .arg(opt_str_flag("title", "TITLE").required(true))
                        .arg(opt_str_flag("body", "BODY").required(true))
                        .arg(opt_str_flag("date", "YYYY-MM-DD"))
                        .arg(opt_str_flag(
                            "category",
                            "record|benchmark|change|decision|incident|note",
                        ))
                        .arg(opt_str_flag("prs", "PRS"))
                        .arg(opt_str_flag("task", "TASK_ID"))
                        .arg(opt_str_flag("author", "AUTHOR"))
                        .arg(opt_str_flag("project", "PROJECT")),
                ),
        )
        .subcommand(
            ClapCommand::new("list")
                .about("List stored CI budget readings and journal notes from SQLite")
                .arg(opt_str_flag("project", "PROJECT")),
        )
        .subcommand(
            ClapCommand::new("import")
                .about("Idempotently import CI Journey readings and notes into SQLite")
                .arg(flag_path("journal"))
                .arg(flag_path("budget-tsv"))
                .arg(
                    Arg::new("from-ledger")
                        .long("from-ledger")
                        .action(ArgAction::SetTrue)
                        .help("Import CI-BUDGET OK/RED readings from SQLite ledger_entries"),
                )
                .arg(opt_str_flag("project", "PROJECT")),
        )
}

fn ledger_subcommand() -> ClapCommand {
    ClapCommand::new("ledger")
        .about("Append, query, import, export, and check verdicts on the SQLite ledger bus")
        .subcommand_required(true)
        .subcommand(
            ClapCommand::new("append")
                .about("Append one row to the ledger (optionally exporting waiting.tsv atomically)")
                .arg(Arg::new("route").value_name("FROM->TO").required(true))
                .arg(Arg::new("status").value_name("STATUS").required(true))
                .arg(Arg::new("text").value_name("TEXT").required(true))
                .arg(opt_i64_flag("pr", "N"))
                .arg(opt_str_flag("request-id", "ID"))
                .arg(flag_path("export"))
                .arg(flag_path("lock-file")),
        )
        .subcommand(
            ClapCommand::new("tail")
                .about("Read recent or paginated rows from the ledger")
                .arg(opt_i64_flag("limit", "N"))
                .arg(opt_i64_flag("since-id", "ID"))
                .arg(opt_str_flag("from", "AGENT"))
                .arg(opt_str_flag("to", "AGENT"))
                .arg(opt_str_flag("status", "STATUS"))
                .arg(opt_i64_flag("pr", "N"))
                .arg(opt_str_flag("contains", "QUERY")),
        )
        .subcommand(
            ClapCommand::new("verdict")
                .about("Decide a PR review verdict with review_verdict.py parity")
                .arg(opt_i64_flag("pr", "N").required(true))
                .arg(opt_str_flag("head-sha", "SHA")),
        )
        .subcommand(
            ClapCommand::new("find")
                .about("Find a PR review verdict (alias for ledger verdict)")
                .arg(opt_i64_flag("pr", "N").required(true))
                .arg(
                    Arg::new("verdict")
                        .long("verdict")
                        .action(ArgAction::SetTrue),
                )
                .arg(opt_str_flag("head-sha", "SHA")),
        )
        .subcommand(
            ClapCommand::new("import")
                .about("Idempotently import a waiting.tsv file into the SQLite ledger")
                .arg(Arg::new("path").value_name("PATH").required(true))
                .arg(opt_str_flag("source", "NAME")),
        )
        .subcommand(
            ClapCommand::new("export")
                .about("Atomically export the SQLite ledger to waiting.tsv")
                .arg(Arg::new("path").value_name("PATH").required(true))
                .arg(opt_i64_flag("limit", "N"))
                .arg(flag_path("lock-file")),
        )
}

fn ledger_relay_subcommand() -> ClapCommand {
    ClapCommand::new("ledger-relay")
        .about("Inspect the native SQLite ledger_entries -> Main push relay state")
        .subcommand_required(true)
        .subcommand(
            ClapCommand::new("status")
                .about("Show cursor, sent_count, consecutive_fails, and last_error")
                .arg(opt_str_flag("project", "PROJECT")),
        )
}

fn pr_owner_subcommand() -> ClapCommand {
    ClapCommand::new("pr-owner")
        .about("Record, query, and export PR ownership in the SQLite ledger bus")
        .subcommand_required(true)
        .subcommand(
            ClapCommand::new("set")
                .about("Set the owner for a PR (optionally exporting pr-owners.tsv atomically)")
                .arg(i64_arg("pr", "PR").required(true))
                .arg(Arg::new("owner").value_name("OWNER").required(true))
                .arg(opt_str_flag("host", "HOST"))
                .arg(opt_str_flag("session", "SESSION"))
                .arg(opt_str_flag("note", "NOTE"))
                .arg(flag_path("export"))
                .arg(flag_path("lock-file")),
        )
        .subcommand(
            ClapCommand::new("get")
                .about("Read the current recorded owner of a PR")
                .arg(i64_arg("pr", "PR").required(true)),
        )
        .subcommand(ClapCommand::new("ls").about("List all recorded PR owners"))
        .subcommand(
            ClapCommand::new("export")
                .about("Atomically export pr_owners to pr-owners.tsv")
                .arg(Arg::new("path").value_name("PATH").required(true))
                .arg(flag_path("lock-file")),
        )
}

fn pr_watch_subcommand() -> ClapCommand {
    ClapCommand::new("pr-watch")
        .about("Manage native SQLite PR CI and merge-state watches")
        .subcommand_required(true)
        .subcommand(
            ClapCommand::new("add")
                .about("Add or atomically re-arm a PR watch")
                .arg(i64_arg("pr", "PR").required(true))
                .arg(opt_str_flag("sha", "SHA"))
                .arg(opt_str_flag("on-green", "notify|enqueue").default_value("notify"))
                .arg(
                    Arg::new("require-clean")
                        .long("require-clean")
                        .action(ArgAction::SetTrue)
                        .help("Wait until checks=success AND merge_state=CLEAN AND draft=0"),
                )
                .arg(opt_str_flag("note", "TEXT"))
                .arg(opt_str_flag("project", "PROJECT")),
        )
        .subcommand(
            ClapCommand::new("list")
                .alias("ls")
                .about("List active or recent PR watches")
                .arg(
                    Arg::new("all")
                        .long("all")
                        .action(ArgAction::SetTrue)
                        .help("Include completed and cancelled watches"),
                )
                .arg(opt_str_flag("project", "PROJECT")),
        )
        .subcommand(
            ClapCommand::new("cancel")
                .about("Cancel an active PR watch")
                .arg(i64_arg("pr", "PR").required(true))
                .arg(opt_str_flag("project", "PROJECT")),
        )
}

fn coordinator_subcommand() -> ClapCommand {
    ClapCommand::new("coordinator")
        .about("Register, list, or remove multi-coordinator routing identities")
        .subcommand_required(true)
        .subcommand(
            ClapCommand::new("register")
                .about("Register or update a coordinator identity in SQLite")
                .arg(
                    Arg::new("name")
                        .value_name("NAME")
                        .required(true)
                        .help("Normalized coordinator name (for example main, pp, alpha)"),
                )
                .arg(opt_str_flag("session", "UUID").required(true))
                .arg(opt_str_flag("server", "SERVER_ID"))
                .arg(opt_str_flag("role", "primary|secondary").default_value("secondary"))
                .arg(opt_str_flag("project", "PROJECT")),
        )
        .subcommand(
            ClapCommand::new("list")
                .alias("ls")
                .about("List registered coordinators for a project")
                .arg(
                    Arg::new("all")
                        .long("all")
                        .action(ArgAction::SetTrue)
                        .help("Include inactive coordinators"),
                )
                .arg(opt_str_flag("project", "PROJECT")),
        )
        .subcommand(
            ClapCommand::new("remove")
                .alias("rm")
                .about("Remove a registered coordinator identity")
                .arg(Arg::new("name").value_name("NAME").required(true))
                .arg(opt_str_flag("project", "PROJECT")),
        )
}

fn playbook_subcommand() -> ClapCommand {
    ClapCommand::new("playbook")
        .about("Manage observed playbook runs")
        .subcommand_required(true)
        .subcommand(
            ClapCommand::new("dismiss")
                .about("Dismiss a stale failed playbook run so it no longer triggers alerts")
                .arg(
                    Arg::new("run-id")
                        .value_name("RUN_ID")
                        .required(true)
                        .help("Playbook run identifier (for example run_f32520)"),
                ),
        )
}

fn train_state_subcommand(name: &'static str, about: &'static str) -> ClapCommand {
    ClapCommand::new(name)
        .about(about)
        .arg(i64_arg("pr", "PR").required(true))
        .arg(opt_str_flag("by", "WHO"))
        .arg(opt_str_flag("note", "NOTE"))
}

fn train_subcommand() -> ClapCommand {
    ClapCommand::new("train")
        .about("Manage the SQLite merge-train queue")
        .subcommand_required(true)
        .subcommand(train_state_subcommand(
            "enqueue",
            "Enqueue a PR onto the merge train",
        ))
        .subcommand(train_state_subcommand(
            "wait",
            "Park a PR in waiting state on the merge train",
        ))
        .subcommand(train_state_subcommand(
            "go",
            "Move a PR to queued state on the merge train",
        ))
        .subcommand(train_state_subcommand(
            "running",
            "Mark a PR as running on the merge train",
        ))
        .subcommand(train_state_subcommand(
            "merged",
            "Mark a PR as merged on the merge train",
        ))
        .subcommand(train_state_subcommand(
            "failed",
            "Mark a PR as failed on the merge train",
        ))
        .subcommand(train_state_subcommand(
            "drop",
            "Drop an active PR from the merge train",
        ))
        .subcommand(ClapCommand::new("ls").about("List active merge-train entries"))
}

fn boot_packet_subcommand() -> ClapCommand {
    ClapCommand::new("boot-packet")
        .about("Project a deterministic <=2,200-char coordinator boot packet from SQLite")
        .arg(
            Arg::new("compact")
                .long("compact")
                .action(ArgAction::SetTrue)
                .help("Emit compact structured Markdown instead of full JSON"),
        )
        .arg(
            Arg::new("hook-json")
                .long("hook-json")
                .action(ArgAction::SetTrue)
                .help("Wrap compact Markdown in Claude Code hookSpecificOutput JSON"),
        )
        .arg(opt_str_flag("event", "HOOK_EVENT"))
        .arg(opt_i64_flag("now", "UNIX_SECONDS"))
        .arg(opt_str_flag("project", "PROJECT"))
}

fn checkpoint_subcommand() -> ClapCommand {
    ClapCommand::new("checkpoint")
        .about("Update or inspect the rolling 4-slot coordinator intent checkpoint")
        .subcommand_required(true)
        .subcommand(
            ClapCommand::new("set")
                .about("Partially update rolling coordinator intent slots")
                .arg(opt_str_flag("focus", "TEXT").alias("focus-now"))
                .arg(opt_str_flag("watching", "TEXT").alias("watching-for"))
                .arg(opt_str_flag("orders", "TEXT").alias("standing-orders"))
                .arg(opt_str_flag("next", "TEXT").alias("next-action"))
                .arg(opt_str_flag("by", "WHO").alias("updated-by"))
                .arg(opt_str_flag("project", "PROJECT")),
        )
        .subcommand(
            ClapCommand::new("show")
                .about("Show the current rolling coordinator checkpoint")
                .arg(opt_str_flag("project", "PROJECT")),
        )
}

fn accept_subcommand() -> ClapCommand {
    ClapCommand::new("accept")
        .about("Confirm candidate liveness and request atomic coordinator handoff cutover")
        .arg(opt_str_flag("session", "SESSION"))
        .arg(opt_i64_flag("generation", "N").required(true))
        .arg(opt_str_flag("operation", "OP_ID").alias("operation-id"))
        .arg(opt_str_flag("project", "PROJECT"))
}

fn handoff_subcommand() -> ClapCommand {
    ClapCommand::new("handoff")
        .about("Inspect and control coordinator handoff state and failover profiles")
        .subcommand_required(true)
        .subcommand(
            ClapCommand::new("status")
                .about("Show current coordinator handoff continuity view")
                .arg(opt_str_flag("project", "PROJECT")),
        )
        .subcommand(
            ClapCommand::new("rotate")
                .about("Enqueue a coordinator handoff")
                .arg(opt_i64_flag("generation", "N"))
                .arg(opt_str_flag("profile", "PROFILE_ID"))
                .arg(opt_str_flag(
                    "trigger",
                    "owner|quota_limit|error|age_hygiene",
                ))
                .arg(Arg::new("force").long("force").action(ArgAction::SetTrue))
                .arg(opt_str_flag("project", "PROJECT")),
        )
        .subcommand(
            ClapCommand::new("set-auto")
                .about("Enable or disable automatic coordinator handoff and age hygiene")
                .arg(Arg::new("on").long("on").action(ArgAction::SetTrue))
                .arg(Arg::new("off").long("off").action(ArgAction::SetTrue))
                .arg(
                    Arg::new("automatic")
                        .long("automatic")
                        .value_name("BOOL")
                        .value_parser(value_parser!(bool)),
                )
                .group(
                    ArgGroup::new("auto-mode")
                        .args(["on", "off", "automatic"])
                        .required(true),
                )
                .arg(opt_i64_flag("hygiene-interval-secs", "SECONDS"))
                .arg(opt_str_flag("project", "PROJECT")),
        )
        .subcommand(handoff_profile_subcommand())
}

fn handoff_profile_subcommand() -> ClapCommand {
    ClapCommand::new("profile")
        .about("Manage the ordered coordinator failover profile ring")
        .subcommand_required(true)
        .subcommand(
            ClapCommand::new("list")
                .alias("ls")
                .about("List coordinator failover profiles in priority order"),
        )
        .subcommand(
            ClapCommand::new("set")
                .about("Insert or update a coordinator failover profile")
                .arg(Arg::new("id").value_name("PROFILE_ID").required(true))
                .arg(opt_str_flag("label", "LABEL").required(true))
                .arg(opt_str_flag("provider", "PROVIDER").required(true))
                .arg(opt_i64_flag("priority", "N").required(true))
                .arg(opt_str_flag("model", "MODEL"))
                .arg(opt_str_flag("thinking", "LEVEL"))
                .arg(opt_str_flag("mode-id", "MODE"))
                .arg(
                    Arg::new("disabled")
                        .long("disabled")
                        .action(ArgAction::SetTrue),
                ),
        )
        .subcommand(
            ClapCommand::new("cooldown")
                .about("Place a profile into cooldown until a Unix timestamp")
                .arg(Arg::new("id").value_name("PROFILE_ID").required(true))
                .arg(opt_i64_flag("until", "UNIX_SECONDS").required(true))
                .arg(opt_str_flag("error", "MESSAGE")),
        )
        .subcommand(
            ClapCommand::new("clear-cooldown")
                .about("Clear a profile's active cooldown immediately")
                .arg(Arg::new("id").value_name("PROFILE_ID").required(true)),
        )
}

fn export_contracts_subcommand() -> ClapCommand {
    ClapCommand::new("export-contracts")
        .about("Export generated TypeScript domain constants and OpenAPI 3.1 contract")
        .arg(
            Arg::new("out-dir")
                .long("out-dir")
                .value_name("DIR")
                .default_value(contracts::DEFAULT_OUT_DIR),
        )
        .arg(
            Arg::new("openapi")
                .long("openapi")
                .value_name("PATH")
                .default_value(contracts::DEFAULT_OPENAPI_PATH),
        )
        .arg(
            Arg::new("check")
                .long("check")
                .action(ArgAction::SetTrue)
                .help(
                    "Verify generated contract files are byte-for-byte up to date without writing",
                ),
        )
}

fn run_export_contracts(m: &ArgMatches) -> io::Result<ExitCode> {
    let out_dir = m
        .get_one::<String>("out-dir")
        .map_or(contracts::DEFAULT_OUT_DIR, String::as_str);
    let openapi = m
        .get_one::<String>("openapi")
        .map_or(contracts::DEFAULT_OPENAPI_PATH, String::as_str);
    let mode = if m.get_flag("check") {
        contracts::ExportMode::Check
    } else {
        contracts::ExportMode::Write
    };
    contracts::run_export_contracts(Path::new(out_dir), Path::new(openapi), mode)
}

fn check_rules_subcommand() -> ClapCommand {
    ClapCommand::new("check-rules")
        .about("Evaluate coordination rules against stdin JSON or a waiting ledger")
        .arg(
            Arg::new("all")
                .long("all")
                .alias("full")
                .action(ArgAction::SetTrue),
        )
        .arg(flag_path("waiting-tsv"))
        .arg(
            Arg::new("args")
                .value_name("UNIX_SECONDS|PATH")
                .num_args(0..)
                .allow_negative_numbers(true),
        )
}

fn i64_arg(name: &'static str, value_name: &'static str) -> Arg {
    Arg::new(name)
        .value_name(value_name)
        .value_parser(value_parser!(i64))
        .allow_negative_numbers(true)
}

fn opt_ts_cmd(name: &'static str, about: &'static str) -> ClapCommand {
    ClapCommand::new(name)
        .about(about)
        .arg(i64_arg("at", "UNIX_SECONDS"))
}

fn req_ts_cmd(name: &'static str, about: &'static str) -> ClapCommand {
    ClapCommand::new(name)
        .about(about)
        .arg(i64_arg("now", "UNIX_SECONDS").required(true))
}

fn passthrough_arg() -> Arg {
    Arg::new("args")
        .num_args(0..)
        .trailing_var_arg(true)
        .allow_hyphen_values(true)
}

fn flag_path(name: &'static str) -> Arg {
    Arg::new(name).long(name).value_name("PATH")
}

fn opt_str_flag(name: &'static str, value_name: &'static str) -> Arg {
    Arg::new(name).long(name).value_name(value_name)
}

fn opt_i64_flag(name: &'static str, value_name: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .value_name(value_name)
        .value_parser(value_parser!(i64))
        .allow_negative_numbers(true)
}

fn opt_f64_flag(name: &'static str, value_name: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .value_name(value_name)
        .value_parser(value_parser!(f64))
        .allow_negative_numbers(true)
}

fn allow_host_arg() -> Arg {
    Arg::new("allow-host")
        .long("allow-host")
        .value_name("HOST")
        .action(ArgAction::Append)
}

async fn run_mcp(db_path: &str, m: &ArgMatches) -> io::Result<ExitCode> {
    if let Some(vals) = m.get_many::<String>("attempt") {
        let parts: Vec<&str> = vals.map(String::as_str).collect();
        let [worker, attempt, generation] = parts.as_slice() else {
            return Err(io::Error::other(
                "expected --attempt WORKER ATTEMPT GENERATION",
            ));
        };
        let binding = mcp::Assignment::new(worker, attempt, generation)?;
        return mcp::serve(db_path, None, None, Some(binding)).await;
    }
    if let Some(worker) = m.get_one::<String>("reporter") {
        return mcp::serve(db_path, Some(worker), None, None).await;
    }
    if let Some(vals) = m.get_many::<String>("coordinator") {
        let parts: Vec<&str> = vals.map(String::as_str).collect();
        let binding = match parts.as_slice() {
            [_session] => mcp::CoordinatorBinding::Board,
            [session, generation] => mcp::CoordinatorBinding::term(
                (*session).to_owned(),
                generation.parse().map_err(io::Error::other)?,
            ),
            _ => {
                return Err(io::Error::other(
                    "expected --coordinator SESSION [GENERATION]",
                ));
            }
        };
        return mcp::serve(db_path, None, Some(binding), None).await;
    }
    mcp::serve(db_path, None, None, None).await
}

async fn dispatch_command(
    path: &str,
    name: &str,
    m: &ArgMatches,
) -> io::Result<coord_intake::Reply> {
    Ok(match name {
        "dispatch" => coord_intake::dispatch(path, opt_ts(m, "at")?, &read_stdin()?).await,
        "admin" => coord_intake::administer(path, &read_stdin()?).await,
        "placement" => coord_intake::placement(&read_stdin()?),
        "ci-health" => coord_intake::ci_health(&read_stdin()?, opt_ts(m, "at")?),
        "check-brief" => coord_intake::check_brief(&read_stdin()?),
        "check-rules" => run_check_rules(path, m).await?,
        "migrate-legacy" => {
            let project = m.get_one::<String>("project").map(String::as_str);
            coord_intake::migrate_legacy_dbs(path, project, now()?).await
        }
        "observe-hosts" => {
            let prior = m.get_one::<String>("prior").map(String::as_str);
            run_observe_hosts(path, prior).await?
        }
        "work" => coord_intake::work_cli(path, &var_args(m), now()?).await,
        "oq" => coord_intake::oq_cli(path, &var_args(m), now()?).await,
        "followup" => coord_intake::followup_cli(path, &var_args(m), now()?).await,
        "study" => coord_intake::study_cli(path, &var_args(m), now()?).await,
        "staff-copy" => run_staff_copy(path, m).await?,
        "briefing" => run_briefing(path, m).await?,
        "ci-journey" => run_ci_journey(path, m).await?,
        "ledger" => run_ledger(path, m).await?,
        "ledger-relay" => run_ledger_relay(path, m).await?,
        "pr-owner" => run_pr_owner(path, m).await?,
        "pr-watch" => run_pr_watch(path, m).await?,
        "coordinator" => run_coordinator(path, m).await?,
        "playbook" => run_playbook(path, m).await?,
        "train" => run_train(path, m).await?,
        "checkpoint" => run_checkpoint(path, m).await?,
        "accept" => run_accept(path, m).await?,
        "handoff" => run_handoff(path, m).await?,
        "backup" => coord_intake::backup_database(path, req_str(m, "dest")?).await,
        "launchd-plist" => coord_intake::launchd_plist(&read_stdin()?),
        "gh-sync" => coord_intake::gh_sync(path, req_str(m, "repo")?, now()?).await,
        "gh-deployed" => {
            coord_intake::gh_deployed(path, req_str(m, "repo")?, req_str(m, "sha")?, now()?).await
        }
        "rotation" => coord_intake::rotation(path).await,
        "suggest" => coord_intake::suggest(path, &read_stdin()?).await,
        "sync" => coord_intake::sync(path, &read_stdin()?).await,
        "board" => coord_intake::board(path).await,
        "status" => coord_intake::status(path).await,
        "tick" => coord_intake::tick(path, req_i64(m, "now")?).await,
        "capture" => coord_intake::capture(path, &read_stdin()?).await,
        "resolve" => coord_intake::resolve(path, &read_stdin()?).await,
        "review" => coord_intake::review(path, &read_stdin()?).await,
        "track" => coord_intake::track(path, &read_stdin()?).await,
        "waits" => coord_intake::waits(path, req_i64(m, "now")?).await,
        "inbox" => coord_intake::inbox(path).await,
        "inspect" => coord_intake::inspect(path, req_i64(m, "id")?).await,
        other => return Err(io::Error::other(format!("unknown command: {other}"))),
    })
}

async fn run_watch(db_path: &str, m: &ArgMatches) -> io::Result<ExitCode> {
    let repo = req_str(m, "repo")?.to_owned();
    let mode = if m.get_flag("once") {
        coord_intake::WatchMode::Once
    } else {
        coord_intake::WatchMode::Continuous {
            max_cycles: m.get_one::<usize>("max-cycles").copied(),
        }
    };
    let mut config = coord_intake::WatchConfig::new(db_path.to_owned(), repo, mode);
    config.interval_secs = m.get_one::<u64>("interval").copied().unwrap_or(60);
    config.monitor_json_path = m.get_one::<String>("monitor-json").cloned();
    config.waiting_tsv_path = m.get_one::<String>("waiting-tsv").cloned();
    config.staff_snapshot_path = resolve_staff_snapshot(m);

    let continuous = !matches!(config.mode, coord_intake::WatchMode::Once);
    let reply = coord_intake::watch(config, |cycle| {
        if continuous {
            let _ = writeln!(io::stdout().lock(), "{cycle}");
        }
    })
    .await;
    if !continuous || !reply.succeeded() {
        writeln!(io::stdout().lock(), "{}", reply.json())?;
    }
    Ok(exit_code_for(&reply))
}

fn collect_allowed_hosts(m: &ArgMatches) -> Vec<String> {
    let mut hosts =
        crate::host_allowlist::collect_env_allowed_hosts(|name| std::env::var(name).ok());
    if let Some(vals) = m.get_many::<String>("allow-host") {
        for raw in vals {
            for item in raw.split(',') {
                let trimmed = item.trim();
                if !trimmed.is_empty() {
                    hosts.push(trimmed.to_owned());
                }
            }
        }
    }
    hosts
}

fn resolve_staff_snapshot(m: &ArgMatches) -> Option<String> {
    m.get_one::<String>("staff-snapshot")
        .cloned()
        .or_else(|| std::env::var("COORD_STAFF_SNAPSHOT").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn collect_allowed_tailscale_users() -> Vec<String> {
    let mut users = Vec::new();
    if let Ok(raw_env) = std::env::var("COORD_ALLOW_TAILSCALE_USER") {
        for item in raw_env.split(',') {
            let trimmed = item.trim().to_ascii_lowercase();
            if !trimmed.is_empty() && !users.contains(&trimmed) {
                users.push(trimmed);
            }
        }
    }
    users
}

fn build_serve_config(db_path: &str, m: &ArgMatches) -> http_server::ServeConfig {
    let port = m
        .get_one::<u16>("port")
        .copied()
        .unwrap_or(http_server::DEFAULT_PORT);
    let bind = m
        .get_one::<String>("bind")
        .map_or(http_server::DEFAULT_BIND, String::as_str)
        .to_owned();
    let owner_key_path = m
        .get_one::<String>("owner-key-file")
        .cloned()
        .unwrap_or_else(|| format!("{db_path}.owner-key"));
    http_server::ServeConfig {
        db_path: db_path.to_owned(),
        bind,
        port,
        monitor_json_path: m.get_one::<String>("monitor-json").cloned(),
        owner_key_path,
        board_html_path: m.get_one::<String>("board-html").cloned(),
        allowed_hosts: collect_allowed_hosts(m),
        allowed_tailscale_users: collect_allowed_tailscale_users(),
    }
}

async fn run_serve(db_path: &str, m: &ArgMatches) -> io::Result<ExitCode> {
    owner::train::register_db_path(db_path);
    http_server::serve(build_serve_config(db_path, m)).await
}

fn resolve_run_repo(m: &ArgMatches) -> Option<String> {
    m.get_one::<String>("repo")
        .cloned()
        .or_else(|| std::env::var("COORD_REPO").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn build_unified_watch_config(
    db_path: &str,
    repo: String,
    m: &ArgMatches,
) -> io::Result<coord_intake::WatchConfig> {
    let mut watch_config = coord_intake::WatchConfig::from_env_for_db(
        db_path.to_owned(),
        repo,
        coord_intake::WatchMode::Continuous { max_cycles: None },
    )
    .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
    watch_config.interval_secs = m.get_one::<u64>("interval").copied().unwrap_or(60);
    watch_config.monitor_json_path = m.get_one::<String>("monitor-json").cloned();
    watch_config.waiting_tsv_path = m.get_one::<String>("waiting-tsv").cloned().or_else(|| {
        std::env::var("COORD_WAITING_TSV")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    });
    if let Some(snapshot) = resolve_staff_snapshot(m) {
        watch_config.staff_snapshot_path = Some(snapshot);
    }
    Ok(watch_config)
}

async fn run_unified(db_path: &str, m: &ArgMatches) -> io::Result<ExitCode> {
    owner::train::register_db_path(db_path);
    let serve_config = build_serve_config(db_path, m);
    if let Some(path) = serve_config.board_html_path.as_deref() {
        let _ = http_server::load_board_shell(path)?;
    }
    let listener = http_server::bind_listener(&serve_config.bind, serve_config.port).await?;
    let Some(repo) = resolve_run_repo(m) else {
        return http_server::serve_with_listener(
            listener,
            serve_config,
            http_server::shutdown_signal(),
        )
        .await;
    };

    let watch_config = build_unified_watch_config(db_path, repo, m)?;
    run_unified_with_watch(listener, serve_config, watch_config).await
}

enum UnifiedStop {
    Signal,
    WatchExited(coord_intake::Reply),
    ServerExited(Result<io::Result<ExitCode>, tokio::task::JoinError>),
}

const UNIFIED_SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

async fn run_unified_with_watch(
    listener: tokio::net::TcpListener,
    serve_config: http_server::ServeConfig,
    watch_config: coord_intake::WatchConfig,
) -> io::Result<ExitCode> {
    let question_events = owner::sse::QuestionEventBus::new();
    let live_presence = Arc::new(coord_intake::LivePresenceStore::new());
    let board_cache = Arc::new(http_server::BoardCache::default());
    let handoff_wakeup = Arc::new(tokio::sync::Notify::new());
    let ledger_wakeup = Arc::new(tokio::sync::Notify::new());

    let shared_handles = http_server::ServerSharedHandles {
        question_events: question_events.clone(),
        board_cache: Arc::clone(&board_cache),
        live_presence: Some(Arc::clone(&live_presence)),
        handoff_wakeup: Some(Arc::clone(&handoff_wakeup)),
        ledger_wakeup: Some(Arc::clone(&ledger_wakeup)),
    };
    let watch_bus = question_events.clone();
    let watch_presence = Arc::clone(&live_presence);
    let handoff_bus = question_events.clone();
    let handoff_cache = Arc::clone(&board_cache);
    let handoff_presence = Arc::clone(&live_presence);
    let handoff_config = watch_config.clone();
    let relay_config = watch_config.clone();

    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let mut server_task = tokio::spawn(async move {
        http_server::serve_with_listener_and_bus(
            listener,
            serve_config,
            shared_handles,
            async move {
                let _ = shutdown_rx.await;
            },
        )
        .await
    });

    let stop = {
        let watch_fut = Box::pin(coord_intake::watch_with_presence(
            watch_config,
            Some(watch_presence),
            move |cycle| {
                let _ = writeln!(io::stdout().lock(), "{cycle}");
                watch_bus.notify_refresh();
            },
        ));
        let handoff_fut = Box::pin(handoff_config.run_handoff_supervisor(
            Some(handoff_presence),
            handoff_wakeup,
            move || {
                handoff_cache.invalidate();
                handoff_bus.notify_board();
            },
        ));
        let ledger_relay_fut = Box::pin(relay_config.run_ledger_relay_loop(ledger_wakeup));
        tokio::select! {
            () = http_server::shutdown_signal() => UnifiedStop::Signal,
            reply = watch_fut => UnifiedStop::WatchExited(reply),
            () = handoff_fut => UnifiedStop::Signal,
            () = ledger_relay_fut => UnifiedStop::Signal,
            res = &mut server_task => UnifiedStop::ServerExited(res),
        }
    };

    match stop {
        UnifiedStop::Signal => {
            question_events.shutdown();
            let _ = shutdown_tx.send(());
            await_server_shutdown(server_task).await
        }
        UnifiedStop::WatchExited(reply) => {
            question_events.shutdown();
            let _ = shutdown_tx.send(());
            let _ = await_server_shutdown(server_task).await;
            if !reply.succeeded() {
                writeln!(io::stdout().lock(), "{}", reply.json())?;
            }
            Ok(exit_code_for(&reply))
        }
        UnifiedStop::ServerExited(res) => {
            question_events.shutdown();
            res.map_err(io::Error::other)?
        }
    }
}

async fn await_server_shutdown(
    mut server_task: tokio::task::JoinHandle<io::Result<ExitCode>>,
) -> io::Result<ExitCode> {
    if let Ok(join_res) = tokio::time::timeout(UNIFIED_SHUTDOWN_TIMEOUT, &mut server_task).await {
        join_res.map_err(io::Error::other)?
    } else {
        server_task.abort();
        Ok(ExitCode::SUCCESS)
    }
}

async fn run_serve_staff(db_path: &str, m: &ArgMatches) -> io::Result<ExitCode> {
    let port = m.get_one::<u16>("port").copied().unwrap_or(7841);
    let bind = m
        .get_one::<String>("bind")
        .map_or(http_server::DEFAULT_BIND, String::as_str);
    let allowed_hosts = m
        .get_many::<String>("allow-host")
        .map(|vals| vals.cloned().collect())
        .unwrap_or_default();
    let snapshot_path = resolve_staff_snapshot(m);
    staff_server::serve_staff(staff_server::StaffServeConfig {
        db_path: db_path.to_owned(),
        bind_addr: http_server::format_bind_addr(bind, port),
        allowed_hosts,
        snapshot_path,
    })
    .await
}

fn extract_feedback_args(db_path: &str, m: &ArgMatches) -> io::Result<(Vec<String>, String)> {
    let mut monitor_json_path = m
        .get_one::<String>("monitor-json")
        .cloned()
        .unwrap_or_else(|| format!("{db_path}.monitor.json"));
    let mut positional = Vec::new();
    let mut iter = var_args(m).into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--monitor-json" {
            monitor_json_path = iter
                .next()
                .ok_or_else(|| io::Error::other("missing value for --monitor-json"))?;
        } else if let Some(val) = arg.strip_prefix("--monitor-json=") {
            val.clone_into(&mut monitor_json_path);
        } else {
            positional.push(arg);
        }
    }
    Ok((positional, monitor_json_path))
}

async fn run_feedback(db_path: &str, m: &ArgMatches) -> io::Result<ExitCode> {
    let (positional, monitor_json_path) = extract_feedback_args(db_path, m)?;
    let reply =
        coord_intake::feedback(db_path, &positional, Some(&monitor_json_path), now()?).await;
    write_reply(&reply)
}

#[derive(Clone, Copy)]
enum RulesScopeFlag {
    Active,
    Full,
}

enum CheckRulesSource {
    PipedJson(String),
    DefaultLedger(String),
}

async fn run_check_rules(db_path: &str, m: &ArgMatches) -> io::Result<coord_intake::Reply> {
    let scope_flag = if m.get_flag("all") {
        RulesScopeFlag::Full
    } else {
        RulesScopeFlag::Active
    };
    let mut positional_tsv = None;
    let mut at_secs = None;
    if let Some(vals) = m.get_many::<String>("args") {
        for raw in vals {
            if let Ok(ts) = raw.parse::<i64>() {
                at_secs = Some(ts);
            } else {
                positional_tsv = Some(raw.as_str());
            }
        }
    }
    let explicit_tsv = m
        .get_one::<String>("waiting-tsv")
        .map(String::as_str)
        .or(positional_tsv);
    let ts = match at_secs {
        Some(v) => v,
        None => now()?,
    };
    match read_check_rules_source(db_path, explicit_tsv, scope_flag).await? {
        CheckRulesSource::PipedJson(payload) => Ok(coord_intake::check_rules(&payload, ts)),
        CheckRulesSource::DefaultLedger(payload) => {
            let ledger_reply = coord_intake::check_rules(&payload, ts);
            if !ledger_reply.succeeded() {
                return Ok(ledger_reply);
            }
            merge_dropped_work_into_rules(db_path, ledger_reply, ts).await
        }
    }
}

async fn merge_dropped_work_into_rules(
    db_path: &str,
    ledger_reply: coord_intake::Reply,
    ts: i64,
) -> io::Result<coord_intake::Reply> {
    let Some(resolved_db) = paths::resolve_existing_db_path(db_path) else {
        return Ok(ledger_reply);
    };
    let monitor_path = format!("{resolved_db}.monitor.json");
    let dw_reply = coord_intake::dropped_work_check(
        &resolved_db,
        None,
        Some(&monitor_path),
        coord_intake::LegacySyncMode::RefreshIfPresent,
        ts,
    )
    .await;
    if !dw_reply.succeeded() {
        return Ok(ledger_reply);
    }
    let Ok(mut combined) = serde_json::from_str::<serde_json::Value>(ledger_reply.json()) else {
        return Ok(ledger_reply);
    };
    let Ok(dw_json) = serde_json::from_str::<serde_json::Value>(dw_reply.json()) else {
        return Ok(ledger_reply);
    };
    if let (Some(dest), Some(extra)) = (
        combined
            .get_mut("findings")
            .and_then(serde_json::Value::as_array_mut),
        dw_json
            .get("findings")
            .and_then(serde_json::Value::as_array),
    ) {
        dest.extend(extra.iter().cloned());
        let new_count = dest.len();
        combined["count"] = serde_json::json!(new_count);
    }
    combined["evaluated_owner_tasks"] = dw_json["evaluated_owner_tasks"].clone();
    combined["queued_launches"] = dw_json["queued_launches"].clone();
    Ok(coord_intake::Reply::from_preformatted_ok(
        combined.to_string(),
    ))
}

async fn read_check_rules_source(
    db_path: &str,
    explicit_tsv: Option<&str>,
    scope_flag: RulesScopeFlag,
) -> io::Result<CheckRulesSource> {
    if let Some(path) = explicit_tsv {
        let raw = std::fs::read_to_string(path)?;
        return Ok(CheckRulesSource::DefaultLedger(
            build_waiting_tsv_payload(db_path, &raw, scope_flag).await,
        ));
    }
    if !io::stdin().is_terminal() {
        let stdin_text = read_stdin()?;
        if !stdin_text.trim().is_empty() {
            return Ok(CheckRulesSource::PipedJson(stdin_text));
        }
    }
    let default_path = paths::default_waiting_tsv_path().ok_or_else(|| {
        io::Error::other(
            "usage: coord _ check-rules [--all] [--waiting-tsv PATH] [unix-seconds] (or pipe JSON on stdin)",
        )
    })?;
    let raw = std::fs::read_to_string(&default_path).map_err(|_| {
        io::Error::other(format!(
            "no stdin JSON and default ledger missing at {}; usage: coord _ check-rules [--all] [--waiting-tsv PATH]",
            default_path.display()
        ))
    })?;
    Ok(CheckRulesSource::DefaultLedger(
        build_waiting_tsv_payload(db_path, &raw, scope_flag).await,
    ))
}

async fn build_waiting_tsv_payload(db_path: &str, raw: &str, scope_flag: RulesScopeFlag) -> String {
    let mut obj = serde_json::json!({ "waiting_tsv": raw });
    match scope_flag {
        RulesScopeFlag::Full => {
            obj["scope"] = serde_json::json!("full");
        }
        RulesScopeFlag::Active => {
            obj["scope"] = serde_json::json!("active");
            if let Some(open_prs) = load_local_open_prs(db_path).await {
                obj["open_prs"] = serde_json::json!(open_prs);
            }
        }
    }
    obj.to_string()
}

async fn load_local_open_prs(db_path: &str) -> Option<Vec<u64>> {
    let resolved_db = paths::resolve_existing_db_path(db_path)?;
    let cmd = serde_json::json!({
        "kind": "load_workboard",
        "project": coord_intake::resolve_project(None)
    });
    let reply = coord_intake::administer(&resolved_db, &cmd.to_string()).await;
    if !reply.succeeded() {
        return None;
    }
    let doc: serde_json::Value = serde_json::from_str(reply.json()).ok()?;
    let tasks = doc.get("tasks").and_then(serde_json::Value::as_array)?;
    let mut prs = BTreeSet::new();
    for task in tasks {
        if let Some(task_prs) = task.get("prs").and_then(serde_json::Value::as_array) {
            for pr in task_prs {
                if pr.get("state").and_then(serde_json::Value::as_str) == Some("open")
                    && let Some(num) = pr.get("n").and_then(serde_json::Value::as_u64)
                {
                    prs.insert(num);
                }
            }
        }
    }
    (!prs.is_empty()).then(|| prs.into_iter().collect())
}

fn req_str<'a>(m: &'a ArgMatches, id: &str) -> io::Result<&'a str> {
    m.get_one::<String>(id)
        .map(String::as_str)
        .ok_or_else(|| io::Error::other(format!("missing argument: {id}")))
}

fn req_i64(m: &ArgMatches, id: &str) -> io::Result<i64> {
    m.get_one::<i64>(id)
        .copied()
        .ok_or_else(|| io::Error::other(format!("missing argument: {id}")))
}

fn req_f64(m: &ArgMatches, id: &str) -> io::Result<f64> {
    m.get_one::<f64>(id)
        .copied()
        .ok_or_else(|| io::Error::other(format!("missing argument: {id}")))
}

fn opt_ts(m: &ArgMatches, id: &str) -> io::Result<i64> {
    match m.get_one::<i64>(id).copied() {
        Some(ts) => Ok(ts),
        None => now(),
    }
}

fn var_args(m: &ArgMatches) -> Vec<String> {
    m.get_many::<String>("args")
        .map(|vals| vals.cloned().collect())
        .unwrap_or_default()
}

fn read_stdin() -> io::Result<String> {
    io::read_to_string(io::stdin().lock())
}

fn write_reply(reply: &coord_intake::Reply) -> io::Result<ExitCode> {
    writeln!(io::stdout().lock(), "{}", reply.json())?;
    Ok(exit_code_for(reply))
}

fn exit_code_for(reply: &coord_intake::Reply) -> ExitCode {
    if reply.succeeded() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn now() -> io::Result<i64> {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?;
    i64::try_from(elapsed.as_secs()).map_err(io::Error::other)
}

async fn run_observe_hosts(
    db_path: &str,
    explicit_prior: Option<&str>,
) -> io::Result<coord_intake::Reply> {
    let config = coord_intake::FleetObserverConfig::from_env().map_err(io::Error::other)?;
    let fallback_prior = (db_path != "_").then(|| format!("{db_path}.monitor.json"));
    let prior = explicit_prior.or(fallback_prior.as_deref());
    Ok(coord_intake::observe_fleet(config, prior, now()?).await)
}

async fn run_staff_copy(db_path: &str, m: &ArgMatches) -> io::Result<coord_intake::Reply> {
    let (sub_name, sub_m) = m
        .subcommand()
        .ok_or_else(|| io::Error::other("missing staff-copy subcommand"))?;
    match sub_name {
        "set" => {
            let task_id = req_str(sub_m, "task-id")?;
            let title = req_str(sub_m, "title")?;
            let update = req_str(sub_m, "update")?;
            Ok(coord_intake::staff_copy_set(db_path, task_id, title, update, now()?).await)
        }
        "list" => Ok(coord_intake::staff_copy_list(db_path).await),
        other => Err(io::Error::other(format!(
            "unknown staff-copy subcommand: {other}"
        ))),
    }
}

async fn run_briefing(db_path: &str, m: &ArgMatches) -> io::Result<coord_intake::Reply> {
    let (sub_name, sub_m) = m
        .subcommand()
        .ok_or_else(|| io::Error::other("missing briefing subcommand"))?;
    match sub_name {
        "publish" => {
            let raw = match sub_m.get_one::<String>("file") {
                Some(file_path) => std::fs::read_to_string(file_path)?,
                None => read_stdin()?,
            };
            let payload = apply_briefing_overrides(
                raw,
                sub_m.get_one::<String>("slot").map(String::as_str),
                sub_m.get_one::<String>("date").map(String::as_str),
                sub_m.get_one::<String>("project").map(String::as_str),
            );
            Ok(coord_intake::publish_summary(db_path, &payload, now()?).await)
        }
        "miss" => {
            let date = req_str(sub_m, "date")?;
            let slot = req_str(sub_m, "slot")?;
            let reason = req_str(sub_m, "reason")?;
            let project = sub_m.get_one::<String>("project").map(String::as_str);
            Ok(
                coord_intake::record_missed_slot(db_path, project, date, slot, reason, now()?)
                    .await,
            )
        }
        "list" => {
            let project = sub_m.get_one::<String>("project").map(String::as_str);
            if let Some(date) = sub_m.get_one::<String>("date").map(String::as_str) {
                Ok(coord_intake::get_day_briefings(db_path, project, Some(date), now()?).await)
            } else {
                let limit = sub_m.get_one::<usize>("limit").copied();
                Ok(coord_intake::search_briefings(db_path, project, "", limit).await)
            }
        }
        other => Err(io::Error::other(format!(
            "unknown briefing subcommand: {other}"
        ))),
    }
}

async fn run_ci_journey(db_path: &str, m: &ArgMatches) -> io::Result<coord_intake::Reply> {
    use coord_intake::{BudgetReadingInput, ImportSources, JourneyEntryInput, LedgerImportMode};

    let (sub_name, sub_m) = m
        .subcommand()
        .ok_or_else(|| io::Error::other("missing ci-journey subcommand"))?;
    match sub_name {
        "reading" => {
            let (action, action_m) = sub_m
                .subcommand()
                .ok_or_else(|| io::Error::other("missing ci-journey reading subcommand"))?;
            if action != "add" {
                return Err(io::Error::other(format!(
                    "unknown ci-journey reading subcommand: {action}"
                )));
            }
            let input = BudgetReadingInput {
                project: action_m.get_one::<String>("project").cloned(),
                ended_at: req_str(action_m, "end")?.to_owned(),
                runner_min: req_i64(action_m, "minutes")?,
                merged_prs: req_i64(action_m, "merged")?,
                min_per_merged: action_m.get_one::<i64>("per-merge").copied(),
                cancel_pct: req_f64(action_m, "cancelled")?,
                backend_queue_p90: req_f64(action_m, "queue")?,
                status: action_m.get_one::<String>("status").cloned(),
                source: Some("cli".to_owned()),
            };
            Ok(coord_intake::record_budget_reading(db_path, &input, now()?).await)
        }
        "note" => {
            let (action, action_m) = sub_m
                .subcommand()
                .ok_or_else(|| io::Error::other("missing ci-journey note subcommand"))?;
            if action != "add" {
                return Err(io::Error::other(format!(
                    "unknown ci-journey note subcommand: {action}"
                )));
            }
            let input = JourneyEntryInput {
                project: action_m.get_one::<String>("project").cloned(),
                entry_date: action_m.get_one::<String>("date").cloned(),
                title: req_str(action_m, "title")?.to_owned(),
                body: req_str(action_m, "body")?.to_owned(),
                category: action_m.get_one::<String>("category").cloned(),
                prs: action_m.get_one::<String>("prs").cloned(),
                task_id: action_m.get_one::<String>("task").cloned(),
                author: action_m.get_one::<String>("author").cloned(),
                dedup_key: None,
            };
            Ok(coord_intake::add_journey_entry(db_path, &input, now()?).await)
        }
        "list" => {
            let project = sub_m.get_one::<String>("project").map(String::as_str);
            Ok(coord_intake::list_ci_journey(db_path, project).await)
        }
        "import" => {
            let sources = ImportSources {
                project: sub_m.get_one::<String>("project").map(String::as_str),
                journal_md_path: sub_m.get_one::<String>("journal").map(Path::new),
                budget_tsv_path: sub_m.get_one::<String>("budget-tsv").map(Path::new),
                ledger: if sub_m.get_flag("from-ledger") {
                    LedgerImportMode::Include
                } else {
                    LedgerImportMode::Skip
                },
            };
            Ok(coord_intake::import_from_sources(db_path, &sources, now()?).await)
        }
        other => Err(io::Error::other(format!(
            "unknown ci-journey subcommand: {other}"
        ))),
    }
}

fn apply_briefing_overrides(
    raw: String,
    slot: Option<&str>,
    date: Option<&str>,
    project: Option<&str>,
) -> String {
    if slot.is_none() && date.is_none() && project.is_none() {
        return raw;
    }
    let Ok(mut val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return raw;
    };
    if let Some(obj) = val.as_object_mut() {
        if let Some(s) = slot {
            let changed = obj.get("slot").and_then(serde_json::Value::as_str) != Some(s);
            obj.insert("slot".to_owned(), serde_json::json!(s));
            if changed {
                obj.remove("edition_id");
            }
        }
        if let Some(d) = date {
            let changed = obj.get("date").and_then(serde_json::Value::as_str) != Some(d);
            obj.insert("date".to_owned(), serde_json::json!(d));
            if changed {
                obj.remove("edition_id");
            }
        }
        if let Some(p) = project {
            obj.insert("project".to_owned(), serde_json::json!(p));
        }
    }
    val.to_string()
}

fn attach_export_reply(
    primary: coord_intake::Reply,
    export_reply: coord_intake::Reply,
) -> coord_intake::Reply {
    if !export_reply.succeeded() {
        return export_reply;
    }
    let Ok(mut combined) = serde_json::from_str::<serde_json::Value>(primary.json()) else {
        return primary;
    };
    let Ok(export_json) = serde_json::from_str::<serde_json::Value>(export_reply.json()) else {
        return primary;
    };
    combined["export"] = export_json;
    coord_intake::Reply::from_preformatted_ok(combined.to_string())
}

async fn run_ledger_relay(db_path: &str, m: &ArgMatches) -> io::Result<coord_intake::Reply> {
    let (sub_name, sub_m) = m
        .subcommand()
        .ok_or_else(|| io::Error::other("missing ledger-relay subcommand"))?;
    match sub_name {
        "status" => {
            let project = sub_m.get_one::<String>("project").map(String::as_str);
            Ok(coord_intake::read_ledger_relay_status(db_path, project).await)
        }
        other => Err(io::Error::other(format!(
            "unknown ledger-relay subcommand: {other}"
        ))),
    }
}

async fn run_ledger(db_path: &str, m: &ArgMatches) -> io::Result<coord_intake::Reply> {
    use coord_intake::ledger_bus::{self, LedgerAddInput, LedgerTailQuery};

    let (sub_name, sub_m) = m
        .subcommand()
        .ok_or_else(|| io::Error::other("missing ledger subcommand"))?;
    match sub_name {
        "append" => {
            let route = req_str(sub_m, "route")?;
            let (from, to) = route.split_once("->").unwrap_or((route, ""));
            let input = LedgerAddInput {
                from: from.to_owned(),
                to: to.to_owned(),
                status: req_str(sub_m, "status")?.to_owned(),
                text: req_str(sub_m, "text")?.to_owned(),
                pr: sub_m.get_one::<i64>("pr").copied(),
                request_id: sub_m.get_one::<String>("request-id").cloned(),
                ..LedgerAddInput::default()
            };
            let reply = ledger_bus::ledger_add(db_path, &input).await;
            if !reply.succeeded() {
                return Ok(reply);
            }
            let Some(export_path) = sub_m.get_one::<String>("export") else {
                return Ok(reply);
            };
            let lock = sub_m.get_one::<String>("lock-file").map(Path::new);
            let export_reply =
                ledger_bus::export_waiting_tsv_atomic(db_path, export_path, None, lock).await;
            Ok(attach_export_reply(reply, export_reply))
        }
        "tail" => {
            let query = LedgerTailQuery {
                limit: sub_m.get_one::<i64>("limit").copied(),
                since_id: sub_m.get_one::<i64>("since-id").copied(),
                from: sub_m.get_one::<String>("from").cloned(),
                to: sub_m.get_one::<String>("to").cloned(),
                status: sub_m.get_one::<String>("status").cloned(),
                pr: sub_m.get_one::<i64>("pr").copied(),
                contains: sub_m.get_one::<String>("contains").cloned(),
            };
            Ok(ledger_bus::ledger_tail(db_path, &query).await)
        }
        "verdict" | "find" => {
            let pr = req_i64(sub_m, "pr")?;
            let head_sha = sub_m.get_one::<String>("head-sha").map(String::as_str);
            Ok(ledger_bus::review_verdict(db_path, pr, head_sha).await)
        }
        "import" => {
            let path = req_str(sub_m, "path")?;
            let source = sub_m
                .get_one::<String>("source")
                .map_or("waiting.tsv", String::as_str);
            Ok(ledger_bus::import_waiting_tsv_with_source(db_path, path, source).await)
        }
        "export" => {
            let path = req_str(sub_m, "path")?;
            let limit = sub_m.get_one::<i64>("limit").copied();
            let lock = sub_m.get_one::<String>("lock-file").map(Path::new);
            Ok(ledger_bus::export_waiting_tsv_atomic(db_path, path, limit, lock).await)
        }
        other => Err(io::Error::other(format!(
            "unknown ledger subcommand: {other}"
        ))),
    }
}

async fn run_pr_owner(db_path: &str, m: &ArgMatches) -> io::Result<coord_intake::Reply> {
    use coord_intake::ledger_bus::{self, PrOwnerInput};

    let (sub_name, sub_m) = m
        .subcommand()
        .ok_or_else(|| io::Error::other("missing pr-owner subcommand"))?;
    match sub_name {
        "set" => {
            let input = PrOwnerInput {
                pr: req_i64(sub_m, "pr")?,
                owner: req_str(sub_m, "owner")?.to_owned(),
                host: sub_m.get_one::<String>("host").cloned(),
                session_id: sub_m.get_one::<String>("session").cloned(),
                note: sub_m.get_one::<String>("note").cloned(),
            };
            let reply = ledger_bus::pr_owner_set(db_path, &input).await;
            if !reply.succeeded() {
                return Ok(reply);
            }
            let Some(export_path) = sub_m.get_one::<String>("export") else {
                return Ok(reply);
            };
            let lock = sub_m.get_one::<String>("lock-file").map(Path::new);
            let export_reply =
                ledger_bus::export_pr_owners_tsv_atomic(db_path, export_path, lock).await;
            Ok(attach_export_reply(reply, export_reply))
        }
        "get" => Ok(ledger_bus::pr_owner_get(db_path, req_i64(sub_m, "pr")?).await),
        "ls" => Ok(ledger_bus::pr_owner_list(db_path).await),
        "export" => {
            let path = req_str(sub_m, "path")?;
            let lock = sub_m.get_one::<String>("lock-file").map(Path::new);
            Ok(ledger_bus::export_pr_owners_tsv_atomic(db_path, path, lock).await)
        }
        other => Err(io::Error::other(format!(
            "unknown pr-owner subcommand: {other}"
        ))),
    }
}

async fn run_pr_watch(db_path: &str, m: &ArgMatches) -> io::Result<coord_intake::Reply> {
    let (sub_name, sub_m) = m
        .subcommand()
        .ok_or_else(|| io::Error::other("missing pr-watch subcommand"))?;
    match sub_name {
        "add" => {
            let on_green = req_str(sub_m, "on-green")?
                .parse::<coord_intake::PrWatchAction>()
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err.to_string()))?;
            let input = coord_intake::AddPrWatchInput {
                project: sub_m.get_one::<String>("project").cloned(),
                pr: req_i64(sub_m, "pr")?,
                expected_head_sha: sub_m.get_one::<String>("sha").cloned(),
                on_green,
                require_clean: sub_m.get_flag("require-clean"),
                note: sub_m.get_one::<String>("note").cloned(),
            };
            Ok(coord_intake::add_pr_watch(db_path, &input, now()?).await)
        }
        "list" => {
            let project = sub_m.get_one::<String>("project").map(String::as_str);
            let scope = if sub_m.get_flag("all") {
                coord_intake::PrWatchListScope::IncludeDone
            } else {
                coord_intake::PrWatchListScope::ActiveOnly
            };
            Ok(coord_intake::list_pr_watches(db_path, project, scope).await)
        }
        "cancel" => {
            let project = sub_m.get_one::<String>("project").map(String::as_str);
            let pr = req_i64(sub_m, "pr")?;
            Ok(coord_intake::cancel_pr_watch(db_path, project, pr, now()?).await)
        }
        other => Err(io::Error::other(format!(
            "unknown pr-watch subcommand: {other}"
        ))),
    }
}

async fn run_coordinator(db_path: &str, m: &ArgMatches) -> io::Result<coord_intake::Reply> {
    let (sub_name, sub_m) = m
        .subcommand()
        .ok_or_else(|| io::Error::other("missing coordinator subcommand"))?;
    match sub_name {
        "register" => {
            let role = req_str(sub_m, "role")?
                .parse::<coord_intake::CoordinatorRole>()
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err.to_string()))?;
            let input = coord_intake::RegisterCoordinatorInput {
                project: sub_m.get_one::<String>("project").cloned(),
                name: req_str(sub_m, "name")?.to_owned(),
                role,
                host_server_id: sub_m.get_one::<String>("server").cloned(),
                session_id: req_str(sub_m, "session")?.to_owned(),
            };
            Ok(coord_intake::register_coordinator(db_path, &input, now()?).await)
        }
        "list" => {
            let project = sub_m.get_one::<String>("project").map(String::as_str);
            let scope = if sub_m.get_flag("all") {
                coord_intake::CoordinatorListScope::IncludeInactive
            } else {
                coord_intake::CoordinatorListScope::ActiveOnly
            };
            Ok(coord_intake::list_coordinators(db_path, project, scope).await)
        }
        "remove" => {
            let project = sub_m.get_one::<String>("project").map(String::as_str);
            let name = req_str(sub_m, "name")?;
            Ok(coord_intake::remove_coordinator(db_path, project, name).await)
        }
        other => Err(io::Error::other(format!(
            "unknown coordinator subcommand: {other}"
        ))),
    }
}

async fn run_playbook(db_path: &str, m: &ArgMatches) -> io::Result<coord_intake::Reply> {
    let (sub_name, sub_m) = m
        .subcommand()
        .ok_or_else(|| io::Error::other("missing playbook subcommand"))?;
    match sub_name {
        "dismiss" => {
            let run_id = req_str(sub_m, "run-id")?;
            Ok(coord_intake::dismiss_playbook_run(db_path, run_id, now()?).await)
        }
        other => Err(io::Error::other(format!(
            "unknown playbook subcommand: {other}"
        ))),
    }
}

async fn run_train(db_path: &str, m: &ArgMatches) -> io::Result<coord_intake::Reply> {
    use coord_intake::ledger_bus::{self, TrainInput};

    let (sub_name, sub_m) = m
        .subcommand()
        .ok_or_else(|| io::Error::other("missing train subcommand"))?;
    match sub_name {
        "ls" => Ok(ledger_bus::train_list(db_path).await),
        "enqueue" => {
            let input = TrainInput {
                pr: req_i64(sub_m, "pr")?,
                by: sub_m.get_one::<String>("by").cloned(),
                note: sub_m.get_one::<String>("note").cloned(),
            };
            Ok(ledger_bus::train_enqueue(db_path, &input).await)
        }
        "drop" => {
            let input = TrainInput {
                pr: req_i64(sub_m, "pr")?,
                by: sub_m.get_one::<String>("by").cloned(),
                note: sub_m.get_one::<String>("note").cloned(),
            };
            Ok(ledger_bus::train_drop(db_path, &input).await)
        }
        "wait" | "go" | "running" | "merged" | "failed" => {
            let pr = req_i64(sub_m, "pr")?;
            let by = sub_m.get_one::<String>("by").map(String::as_str);
            let note = sub_m.get_one::<String>("note").map(String::as_str);
            Ok(ledger_bus::train_set_state(db_path, pr, sub_name, by, note, now()?).await)
        }
        other => Err(io::Error::other(format!(
            "unknown train subcommand: {other}"
        ))),
    }
}

async fn run_boot_packet(db_path: &str, m: &ArgMatches) -> io::Result<ExitCode> {
    let project = m.get_one::<String>("project").map(String::as_str);
    let ts = opt_ts(m, "now")?;
    let hook_json = m.get_flag("hook-json");
    let compact = m.get_flag("compact");

    if hook_json || compact {
        let packet = coord_intake::build_boot_packet(db_path, project, ts)
            .await
            .map_err(io::Error::other)?;
        if hook_json {
            let event = m
                .get_one::<String>("event")
                .cloned()
                .or_else(read_hook_event_from_stdin);
            writeln!(
                io::stdout().lock(),
                "{}",
                packet.hook_json(event.as_deref())
            )?;
        } else {
            writeln!(io::stdout().lock(), "{}", packet.compact_markdown)?;
        }
        return Ok(ExitCode::SUCCESS);
    }

    let reply = coord_intake::boot_packet_reply(db_path, project, ts).await;
    write_reply(&reply)
}

fn read_hook_event_from_stdin() -> Option<String> {
    if io::stdin().is_terminal() {
        return None;
    }
    let raw = read_stdin().ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    parsed
        .get("hook_event_name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

async fn run_checkpoint(db_path: &str, m: &ArgMatches) -> io::Result<coord_intake::Reply> {
    let (sub_name, sub_m) = m
        .subcommand()
        .ok_or_else(|| io::Error::other("missing checkpoint subcommand"))?;
    match sub_name {
        "set" => {
            let patch = coord_intake::CheckpointPatchInput {
                project: sub_m.get_one::<String>("project").cloned(),
                focus_now: sub_m.get_one::<String>("focus").cloned(),
                watching_for: sub_m.get_one::<String>("watching").cloned(),
                standing_orders: sub_m.get_one::<String>("orders").cloned(),
                next_action: sub_m.get_one::<String>("next").cloned(),
                updated_by: sub_m.get_one::<String>("by").cloned(),
            };
            Ok(coord_intake::set_checkpoint(db_path, &patch, now()?).await)
        }
        "show" => {
            let project = sub_m.get_one::<String>("project").map(String::as_str);
            Ok(coord_intake::get_checkpoint(db_path, project).await)
        }
        other => Err(io::Error::other(format!(
            "unknown checkpoint subcommand: {other}"
        ))),
    }
}

async fn run_accept(db_path: &str, m: &ArgMatches) -> io::Result<coord_intake::Reply> {
    let session = m
        .get_one::<String>("session")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(mcp::resolve_session_from_env)
        .ok_or_else(|| {
            io::Error::other("missing --session (or set PASEO_AGENT_ID + COORD_COORDINATOR_SERVER)")
        })?;
    let generation = req_i64(m, "generation")?;
    let operation_id = m
        .get_one::<String>("operation")
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::env::var("COORD_HANDOFF_OPERATION")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .ok_or_else(|| io::Error::other("missing --operation <OP_ID>"))?;
    let input = coord_intake::AcceptHandoffInput {
        project: m.get_one::<String>("project").cloned(),
        session,
        generation,
        operation_id,
    };
    Ok(coord_intake::accept_handoff(db_path, &input, now()?).await)
}

async fn run_handoff(db_path: &str, m: &ArgMatches) -> io::Result<coord_intake::Reply> {
    let (sub_name, sub_m) = m
        .subcommand()
        .ok_or_else(|| io::Error::other("missing handoff subcommand"))?;
    match sub_name {
        "status" => {
            let project = sub_m.get_one::<String>("project").map(String::as_str);
            Ok(coord_intake::read_continuity_view(db_path, project, now()?).await)
        }
        "rotate" => {
            let trigger = match sub_m.get_one::<String>("trigger") {
                Some(raw) => raw
                    .parse::<coord_intake::HandoffTrigger>()
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?,
                None => coord_intake::HandoffTrigger::Owner,
            };
            let input = coord_intake::EnqueueHandoffInput {
                project: sub_m.get_one::<String>("project").cloned(),
                trigger,
                target_profile: sub_m.get_one::<String>("profile").cloned(),
                force: sub_m.get_flag("force"),
                expected_generation: sub_m.get_one::<i64>("generation").copied(),
                from_session: None,
                from_profile: None,
            };
            Ok(coord_intake::enqueue_handoff(db_path, &input, now()?).await)
        }
        "set-auto" => {
            let automatic = if sub_m.get_flag("on") {
                true
            } else if sub_m.get_flag("off") {
                false
            } else {
                sub_m
                    .get_one::<bool>("automatic")
                    .copied()
                    .ok_or_else(|| io::Error::other("expected --on, --off, or --automatic"))?
            };
            let input = coord_intake::AutoPolicyInput {
                project: sub_m.get_one::<String>("project").cloned(),
                automatic,
                hygiene_interval_secs: sub_m.get_one::<i64>("hygiene-interval-secs").copied(),
            };
            Ok(coord_intake::set_auto_policy(db_path, &input, now()?).await)
        }
        "profile" => run_handoff_profile(db_path, sub_m).await,
        other => Err(io::Error::other(format!(
            "unknown handoff subcommand: {other}"
        ))),
    }
}

async fn run_handoff_profile(db_path: &str, m: &ArgMatches) -> io::Result<coord_intake::Reply> {
    let (sub_name, sub_m) = m
        .subcommand()
        .ok_or_else(|| io::Error::other("missing handoff profile subcommand"))?;
    match sub_name {
        "list" => Ok(coord_intake::list_profiles(db_path).await),
        "set" => {
            let input = coord_intake::UpsertProfileInput {
                id: req_str(sub_m, "id")?.to_owned(),
                label: req_str(sub_m, "label")?.to_owned(),
                provider: req_str(sub_m, "provider")?.to_owned(),
                model: sub_m.get_one::<String>("model").cloned(),
                thinking: sub_m.get_one::<String>("thinking").cloned(),
                mode_id: sub_m.get_one::<String>("mode-id").cloned(),
                priority: req_i64(sub_m, "priority")?,
                enabled: Some(!sub_m.get_flag("disabled")),
            };
            Ok(coord_intake::upsert_profile(db_path, &input, now()?).await)
        }
        "cooldown" => {
            let id = req_str(sub_m, "id")?;
            let until = req_i64(sub_m, "until")?;
            let error = sub_m.get_one::<String>("error").map_or("", String::as_str);
            Ok(coord_intake::set_profile_cooldown(db_path, id, until, error, now()?).await)
        }
        "clear-cooldown" => {
            let id = req_str(sub_m, "id")?;
            Ok(coord_intake::clear_profile_cooldown(db_path, id, now()?).await)
        }
        other => Err(io::Error::other(format!(
            "unknown handoff profile subcommand: {other}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::{build_cli, extract_feedback_args, req_i64, req_str, var_args, with_default_db};

    fn os_args(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    fn coord_db_env(name: &str) -> Option<String> {
        (name == "COORD_DB").then(|| "/path/db".to_owned())
    }

    #[test]
    fn omitted_db_resolves_from_coord_db_and_parses_like_explicit_db() {
        let tails: &[&[&str]] = &[
            &["work", "set", "W1", "--state", "done"],
            &["oq", "ls", "--all"],
            &["followup", "link", "W1", "message/1", "summary"],
            &["staff-copy", "set", "W1", "--title", "T", "--update", "U"],
            &[
                "ledger",
                "append",
                "W3024->main",
                "ACK",
                "done",
                "--pr",
                "3024",
            ],
            &["ledger", "tail", "--limit", "20", "--to", "main"],
            &[
                "ledger",
                "verdict",
                "--pr",
                "3024",
                "--head-sha",
                "abc12345",
            ],
            &[
                "ledger",
                "find",
                "--pr",
                "3024",
                "--verdict",
                "--head-sha",
                "abc12345",
            ],
            &[
                "ledger",
                "import",
                "/tmp/waiting.tsv",
                "--source",
                "waiting.tsv",
            ],
            &[
                "ledger",
                "export",
                "/tmp/waiting.tsv",
                "--limit",
                "50",
                "--lock-file",
                "/tmp/coord.lock",
            ],
            &[
                "pr-owner",
                "set",
                "3024",
                "W3024",
                "--host",
                "pat-dev2",
                "--session",
                "s1",
            ],
            &["pr-owner", "get", "3024"],
            &["pr-owner", "ls"],
            &[
                "pr-owner",
                "export",
                "/tmp/pr-owners.tsv",
                "--lock-file",
                "/tmp/coord.lock",
            ],
            &[
                "train", "enqueue", "3024", "--by", "main", "--note", "ready",
            ],
            &["train", "wait", "3024"],
            &["train", "go", "3024"],
            &["train", "running", "3024"],
            &["train", "merged", "3024"],
            &["train", "failed", "3024"],
            &["train", "drop", "3024"],
            &["train", "ls"],
            &["gh-deployed", "org/repo", "abc1234"],
            &["feedback", "seen", "latest"],
            &["mcp", "--coordinator", "main"],
            &["board"],
            &["status"],
            &["backup", "/tmp/coord.bak.sqlite"],
        ];
        for tail in tails {
            let explicit: Vec<&str> = ["coord", "/path/db"].iter().chain(*tail).copied().collect();
            let omitted: Vec<&str> = std::iter::once("coord")
                .chain(tail.iter().copied())
                .collect();
            let resolved = with_default_db(os_args(&omitted), coord_db_env, |_| true).unwrap();
            assert_eq!(resolved, os_args(&explicit), "argv for {tail:?}");
            let from_env = build_cli().try_get_matches_from(resolved).unwrap();
            let from_arg = build_cli().try_get_matches_from(explicit).unwrap();
            assert_eq!(from_env, from_arg, "parse for {tail:?}");
            assert_eq!(req_str(&from_env, "db").unwrap(), "/path/db");
        }
    }

    #[test]
    fn handoff_cli_subcommands_resolve_default_db_and_parse_cleanly() {
        let tails: &[&[&str]] = &[
            &["boot-packet", "--compact", "--hook-json", "--now", "1700"],
            &[
                "checkpoint",
                "set",
                "--focus",
                "PR #99",
                "--watching",
                "CI",
                "--orders",
                "Hold prod",
                "--next",
                "Advance train",
                "--by",
                "main",
            ],
            &["checkpoint", "show"],
            &[
                "accept",
                "--session",
                "paseo/srv_1/agent-1",
                "--generation",
                "2",
                "--operation",
                "op-1",
            ],
            &["handoff", "status"],
            &["handoff", "rotate", "--profile", "claude-p", "--force"],
            &[
                "handoff",
                "set-auto",
                "--off",
                "--hygiene-interval-secs",
                "14400",
            ],
            &["handoff", "profile", "list"],
            &["handoff", "profile", "clear-cooldown", "claude-m"],
        ];
        for tail in tails {
            let explicit: Vec<&str> = ["coord", "/path/db"].iter().chain(*tail).copied().collect();
            let omitted: Vec<&str> = std::iter::once("coord")
                .chain(tail.iter().copied())
                .collect();
            let resolved = with_default_db(os_args(&omitted), coord_db_env, |_| true).unwrap();
            assert_eq!(resolved, os_args(&explicit), "argv for {tail:?}");
            let from_env = build_cli().try_get_matches_from(resolved).unwrap();
            let from_arg = build_cli().try_get_matches_from(explicit).unwrap();
            assert_eq!(from_env, from_arg, "parse for {tail:?}");
            assert_eq!(req_str(&from_env, "db").unwrap(), "/path/db");
        }
    }

    #[test]
    fn system_db_is_used_when_coord_db_is_unset_and_readable() {
        let argv = os_args(&["coord", "work", "ls"]);
        let no_env = |_: &str| None;
        let empty_db = |name: &str| (name == "COORD_DB").then(|| "  ".to_owned());
        let is_system = |p: &std::path::Path| p == std::path::Path::new(super::SYSTEM_DB_PATH);
        let unset = with_default_db(argv.clone(), no_env, is_system).unwrap();
        assert_eq!(unset[1], OsString::from(super::SYSTEM_DB_PATH));
        let empty = with_default_db(argv.clone(), empty_db, is_system).unwrap();
        assert_eq!(empty[1], OsString::from(super::SYSTEM_DB_PATH));

        let unreadable = with_default_db(argv.clone(), no_env, |_| false).unwrap();
        assert_ne!(unreadable[1], OsString::from(super::SYSTEM_DB_PATH));

        let explicit = with_default_db(argv.clone(), coord_db_env, |_| true).unwrap();
        assert_eq!(
            explicit[1],
            OsString::from("/path/db"),
            "COORD_DB still wins"
        );
        let data_dir = |name: &str| (name == "COORD_DATA_DIR").then(|| "/srv/coord".to_owned());
        let from_dir = with_default_db(argv, data_dir, |_| true).unwrap();
        assert_eq!(from_dir[1], OsString::from("/srv/coord/coord.sqlite"));
    }

    #[test]
    fn explicit_db_and_placeholder_are_kept() {
        for argv in [
            &["coord", "/var/lib/coord/coord.sqlite", "work", "ls"][..],
            &["coord", "_", "check-rules", "--all"],
            &["coord", "--help"],
            &["coord"],
        ] {
            assert_eq!(
                with_default_db(os_args(argv), coord_db_env, |_| true).unwrap(),
                os_args(argv)
            );
        }
    }

    #[test]
    fn coordinator_binding_accepts_session_with_or_without_generation() {
        for (argv, expected) in [
            (
                &["coord", "a.db", "mcp", "--coordinator", "main"][..],
                vec!["main"],
            ),
            (
                &["coord", "a.db", "mcp", "--coordinator", "s1", "2"],
                vec!["s1", "2"],
            ),
        ] {
            let m = build_cli().try_get_matches_from(argv).unwrap();
            let (_, sub) = m.subcommand().unwrap();
            let vals: Vec<&str> = sub
                .get_many::<String>("coordinator")
                .unwrap()
                .map(String::as_str)
                .collect();
            assert_eq!(vals, expected);
        }
    }

    #[test]
    fn help_lists_every_subcommand() {
        let mut cmd = build_cli();
        let help = cmd.render_help().to_string();
        for sub in [
            "mcp",
            "watch",
            "serve",
            "run",
            "backup",
            "serve-staff",
            "staff-copy",
            "ledger",
            "pr-owner",
            "train",
            "boot-packet",
            "checkpoint",
            "accept",
            "handoff",
            "feedback",
            "dispatch",
            "admin",
            "placement",
            "ci-health",
            "check-brief",
            "check-rules",
            "migrate-legacy",
            "observe-hosts",
            "work",
            "oq",
            "followup",
            "launchd-plist",
            "gh-sync",
            "gh-deployed",
            "rotation",
            "suggest",
            "sync",
            "board",
            "status",
            "tick",
            "capture",
            "resolve",
            "review",
            "track",
            "waits",
            "inbox",
            "inspect",
        ] {
            assert!(help.contains(sub), "missing {sub} in help:\n{help}");
        }
    }

    #[test]
    fn passthrough_preserves_flags_and_monitor_json_in_any_position() {
        let m = build_cli()
            .try_get_matches_from([
                "coord",
                "a.db",
                "feedback",
                "queue-launch",
                "w1",
                "T1",
                "--title",
                "Fix bug",
                "--started",
                "--monitor-json",
                "/tmp/m.json",
            ])
            .unwrap();
        let (_, sub) = m.subcommand().unwrap();
        let (pos, mon) = extract_feedback_args("a.db", sub).unwrap();
        assert_eq!(
            pos,
            vec![
                "queue-launch",
                "w1",
                "T1",
                "--title",
                "Fix bug",
                "--started"
            ]
        );
        assert_eq!(mon, "/tmp/m.json");

        let m2 = build_cli()
            .try_get_matches_from([
                "coord",
                "a.db",
                "feedback",
                "--monitor-json",
                "/tmp/pre.json",
                "dropped-work",
                "--no-sync",
            ])
            .unwrap();
        let (_, sub2) = m2.subcommand().unwrap();
        let (pos2, mon2) = extract_feedback_args("a.db", sub2).unwrap();
        assert_eq!(pos2, vec!["dropped-work", "--no-sync"]);
        assert_eq!(mon2, "/tmp/pre.json");

        let m3 = build_cli()
            .try_get_matches_from([
                "coord",
                "a.db",
                "feedback",
                "reported",
                "message/1",
                "-",
                "-",
                "W1",
            ])
            .unwrap();
        let (_, sub3) = m3.subcommand().unwrap();
        let (pos3, _) = extract_feedback_args("a.db", sub3).unwrap();
        assert_eq!(pos3, vec!["reported", "message/1", "-", "-", "W1"]);

        let m4 = build_cli()
            .try_get_matches_from(["coord", "a.db", "feedback", "--dry-run"])
            .unwrap();
        let (_, sub4) = m4.subcommand().unwrap();
        let (pos4, mon4) = extract_feedback_args("a.db", sub4).unwrap();
        assert_eq!(pos4, vec!["--dry-run"]);
        assert_eq!(mon4, "a.db.monitor.json");

        let m5 = build_cli()
            .try_get_matches_from(["coord", "a.db", "feedback"])
            .unwrap();
        let (_, sub5) = m5.subcommand().unwrap();
        let (pos5, mon5) = extract_feedback_args("a.db", sub5).unwrap();
        assert_eq!(pos5.len(), 0);
        assert_eq!(mon5, "a.db.monitor.json");

        for (cmd, args) in [
            ("work", vec!["ls", "--all"]),
            ("oq", vec!["add", "--bug", "--title", "Q"]),
            ("followup", vec!["link", "--dry-run", "--force"]),
        ] {
            let mut argv = vec!["coord", "a.db", cmd];
            argv.extend(args.iter().copied());
            let parsed = build_cli().try_get_matches_from(argv).unwrap();
            let (name, sub) = parsed.subcommand().unwrap();
            assert_eq!(name, cmd);
            assert_eq!(var_args(sub), args);
        }
    }

    #[test]
    fn mcp_watch_serve_and_negative_numbers_parse_compatibly() {
        let m = build_cli()
            .try_get_matches_from(["coord", "a.db", "mcp", "--attempt", "w1", "-1", "2"])
            .unwrap();
        let (_, sub) = m.subcommand().unwrap();
        let vals: Vec<&str> = sub
            .get_many::<String>("attempt")
            .unwrap()
            .map(String::as_str)
            .collect();
        assert_eq!(vals, vec!["w1", "-1", "2"]);

        assert!(
            build_cli()
                .try_get_matches_from([
                    "coord",
                    "a.db",
                    "mcp",
                    "--reporter",
                    "w1",
                    "--coordinator",
                    "s1",
                    "1",
                ])
                .is_err()
        );

        let w = build_cli()
            .try_get_matches_from([
                "coord",
                "a.db",
                "watch",
                "--repo",
                "org/repo",
                "--interval",
                "30",
                "--once",
                "--max-cycles",
                "2",
                "--monitor-json",
                "/tmp/m.json",
                "--waiting-tsv",
                "/tmp/w.tsv",
            ])
            .unwrap();
        let (_, wsub) = w.subcommand().unwrap();
        assert_eq!(req_str(wsub, "repo").unwrap(), "org/repo");
        assert_eq!(wsub.get_one::<u64>("interval").copied(), Some(30));
        assert!(wsub.get_flag("once"));
        assert_eq!(wsub.get_one::<usize>("max-cycles").copied(), Some(2));

        let cr = build_cli()
            .try_get_matches_from(["coord", "_", "check-rules", "--full", "/tmp/w.tsv", "1700"])
            .unwrap();
        assert_eq!(req_str(&cr, "db").unwrap(), "_");
        let (_, crsub) = cr.subcommand().unwrap();
        assert!(crsub.get_flag("all"));
        assert_eq!(var_args(crsub), vec!["/tmp/w.tsv", "1700"]);

        for (cmd, key) in [("tick", "now"), ("waits", "now"), ("inspect", "id")] {
            let parsed = build_cli()
                .try_get_matches_from(["coord", "a.db", cmd, "-1"])
                .unwrap();
            let (_, sub) = parsed.subcommand().unwrap();
            assert_eq!(req_i64(sub, key).unwrap(), -1);
        }
    }

    #[test]
    fn staff_copy_set_and_list_subcommands_parse_cleanly() {
        let set_m = build_cli()
            .try_get_matches_from([
                "coord",
                "a.db",
                "staff-copy",
                "set",
                "W1526",
                "--title",
                "Transfer vehicle selection",
                "--update",
                "The team is updating package transfer vehicle choices now.",
            ])
            .unwrap();
        let (cmd, sub) = set_m.subcommand().unwrap();
        assert_eq!(cmd, "staff-copy");
        let (sub_cmd, inner) = sub.subcommand().unwrap();
        assert_eq!(sub_cmd, "set");
        assert_eq!(req_str(inner, "task-id").unwrap(), "W1526");
        assert_eq!(
            req_str(inner, "title").unwrap(),
            "Transfer vehicle selection"
        );
        assert_eq!(
            req_str(inner, "update").unwrap(),
            "The team is updating package transfer vehicle choices now."
        );

        let list_m = build_cli()
            .try_get_matches_from(["coord", "a.db", "staff-copy", "list"])
            .unwrap();
        let (cmd2, sub2) = list_m.subcommand().unwrap();
        assert_eq!(cmd2, "staff-copy");
        assert_eq!(sub2.subcommand().unwrap().0, "list");
    }

    #[test]
    fn serve_defaults_to_port_7840() {
        let m = build_cli()
            .try_get_matches_from(["coord", "a.db", "serve"])
            .unwrap();
        let (cmd, sub) = m.subcommand().unwrap();
        assert_eq!(cmd, "serve");
        assert_eq!(sub.get_one::<u16>("port").copied(), Some(7840));
        assert_eq!(
            sub.get_one::<String>("bind").map(String::as_str),
            Some("127.0.0.1")
        );
    }

    #[test]
    fn backup_and_run_subcommands_parse_cleanly() {
        let backup = build_cli()
            .try_get_matches_from(["coord", "a.db", "backup", "/tmp/a.bak.sqlite"])
            .unwrap();
        let (cmd, sub) = backup.subcommand().unwrap();
        assert_eq!(cmd, "backup");
        assert_eq!(req_str(sub, "dest").unwrap(), "/tmp/a.bak.sqlite");

        let run = build_cli()
            .try_get_matches_from([
                "coord",
                "/var/lib/coord/coord.sqlite",
                "run",
                "--port",
                "7840",
                "--bind",
                "127.0.0.1",
                "--board-html",
                "/opt/coord/board.html",
                "--allow-host",
                "coord.tailnet.ts.net",
                "--interval",
                "45",
                "--monitor-json",
                "/var/lib/coord/coord.sqlite.monitor.json",
                "--staff-snapshot",
                "/var/lib/coord/staff/staff-status.json",
                "--repo",
                "org/repo",
            ])
            .unwrap();
        let (run_cmd, run_sub) = run.subcommand().unwrap();
        assert_eq!(run_cmd, "run");
        assert_eq!(run_sub.get_one::<u16>("port").copied(), Some(7840));
        assert_eq!(
            run_sub.get_one::<String>("bind").map(String::as_str),
            Some("127.0.0.1")
        );
        assert_eq!(run_sub.get_one::<u64>("interval").copied(), Some(45));
        assert_eq!(
            run_sub.get_one::<String>("board-html").map(String::as_str),
            Some("/opt/coord/board.html")
        );
        assert_eq!(
            run_sub
                .get_many::<String>("allow-host")
                .unwrap()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["coord.tailnet.ts.net"]
        );
        assert_eq!(
            run_sub
                .get_one::<String>("monitor-json")
                .map(String::as_str),
            Some("/var/lib/coord/coord.sqlite.monitor.json")
        );
        assert_eq!(
            run_sub
                .get_one::<String>("staff-snapshot")
                .map(String::as_str),
            Some("/var/lib/coord/staff/staff-status.json")
        );
        assert_eq!(
            run_sub.get_one::<String>("repo").map(String::as_str),
            Some("org/repo")
        );

        let staff = build_cli()
            .try_get_matches_from([
                "coord",
                "_",
                "serve-staff",
                "--allow-host",
                "status.example.com",
                "--staff-snapshot",
                "/var/lib/coord/staff/staff-status.json",
            ])
            .unwrap();
        let (staff_cmd, staff_sub) = staff.subcommand().unwrap();
        assert_eq!(staff_cmd, "serve-staff");
        assert_eq!(
            staff_sub
                .get_one::<String>("staff-snapshot")
                .map(String::as_str),
            Some("/var/lib/coord/staff/staff-status.json")
        );
    }

    #[test]
    fn format_bind_addr_preserves_explicit_port_or_appends_default() {
        use super::http_server::format_bind_addr;
        assert_eq!(format_bind_addr("127.0.0.1", 7841), "127.0.0.1:7841");
        assert_eq!(format_bind_addr("127.0.0.1:9999", 7841), "127.0.0.1:9999");
        assert_eq!(format_bind_addr("[::1]:9999", 7841), "[::1]:9999");
        assert_eq!(format_bind_addr("::1", 7841), "[::1]:7841");
        assert_eq!(format_bind_addr("localhost:8080", 7841), "localhost:8080");
        assert_eq!(format_bind_addr("localhost", 7841), "localhost:7841");
        assert_eq!(format_bind_addr("", 7841), "127.0.0.1:7841");
    }

    #[test]
    fn briefing_subcommands_resolve_default_db_and_parse() {
        let tails: &[&[&str]] = &[
            &[
                "briefing",
                "publish",
                "--slot",
                "06:00",
                "--date",
                "2026-04-17",
                "--file",
                "e.json",
            ],
            &[
                "briefing",
                "miss",
                "--date",
                "2026-04-14",
                "--slot",
                "06:00",
                "--reason",
                "reboot",
            ],
            &["briefing", "list", "--date", "2026-04-17", "--limit", "10"],
        ];
        for tail in tails {
            let mut omitted = vec!["coord"];
            omitted.extend_from_slice(tail);
            let resolved = with_default_db(os_args(&omitted), coord_db_env, |_| false).unwrap();
            let parsed = build_cli().try_get_matches_from(resolved).unwrap();
            assert_eq!(req_str(&parsed, "db").unwrap(), "/path/db");
            assert_eq!(parsed.subcommand_name(), Some("briefing"));
        }
    }

    #[test]
    fn pr_watch_subcommands_resolve_default_db_and_parse() {
        let tails: &[&[&str]] = &[
            &[
                "pr-watch",
                "add",
                "3062",
                "--sha",
                "abc1234",
                "--on-green",
                "enqueue",
                "--require-clean",
                "--note",
                "ci-required",
                "--project",
                "acme/demo",
            ],
            &["pr-watch", "list", "--all", "--project", "acme/demo"],
            &["pr-watch", "cancel", "3062", "--project", "acme/demo"],
        ];
        for tail in tails {
            let mut omitted = vec!["coord"];
            omitted.extend_from_slice(tail);
            let resolved = with_default_db(os_args(&omitted), coord_db_env, |_| false).unwrap();
            let parsed = build_cli().try_get_matches_from(resolved).unwrap();
            assert_eq!(req_str(&parsed, "db").unwrap(), "/path/db");
            assert_eq!(parsed.subcommand_name(), Some("pr-watch"));
        }
    }

    #[test]
    fn coordinator_subcommands_resolve_default_db_and_parse() {
        let tails: &[&[&str]] = &[
            &[
                "coordinator",
                "register",
                "pp",
                "--session",
                "92b7428b-2222-4333-8444-555555555555",
                "--server",
                "srv_7tuFhuo86P5u",
                "--role",
                "secondary",
                "--project",
                "acme/demo",
            ],
            &["coordinator", "list", "--all", "--project", "acme/demo"],
            &["coordinator", "remove", "pp", "--project", "acme/demo"],
        ];
        for tail in tails {
            let mut omitted = vec!["coord"];
            omitted.extend_from_slice(tail);
            let resolved = with_default_db(os_args(&omitted), coord_db_env, |_| false).unwrap();
            let parsed = build_cli().try_get_matches_from(resolved).unwrap();
            assert_eq!(req_str(&parsed, "db").unwrap(), "/path/db");
            assert_eq!(parsed.subcommand_name(), Some("coordinator"));
        }
    }
}
