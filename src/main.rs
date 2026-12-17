//! Local CLI and MCP host. The intake crate owns validation, transactions and all decisions.
mod http_server;
mod mcp;
mod owner;
mod staff_server;

use std::io::{self, IsTerminal as _, Write};
use std::process::ExitCode;

use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command as ClapCommand, value_parser};

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<ExitCode> {
    let matches = build_cli().get_matches();
    let db = req_str(&matches, "db")?;
    let (name, sub) = matches
        .subcommand()
        .ok_or_else(|| io::Error::other("missing subcommand"))?;
    match name {
        "mcp" => run_mcp(db, sub).await,
        "watch" => run_watch(db, sub).await,
        "serve" => run_serve(db, sub).await,
        "serve-staff" => run_serve_staff(db, sub).await,
        "feedback" => run_feedback(db, sub).await,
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
];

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
        serve_staff_subcommand(),
        staff_copy_subcommand(),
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
                .num_args(2)
                .value_names(["SESSION", "GENERATION"])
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
        .arg(flag_path("monitor-json"))
        .arg(flag_path("owner-key-file"))
        .arg(flag_path("board-html"))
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
        .arg(
            Arg::new("allow-host")
                .long("allow-host")
                .value_name("HOST")
                .action(ArgAction::Append),
        )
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
        let [session, generation] = parts.as_slice() else {
            return Err(io::Error::other(
                "expected --coordinator SESSION GENERATION",
            ));
        };
        let binding = coord_intake::Coordinator::bind(
            (*session).to_owned(),
            generation.parse().map_err(io::Error::other)?,
        );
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
        "staff-copy" => run_staff_copy(path, m).await?,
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

async fn run_serve(db_path: &str, m: &ArgMatches) -> io::Result<ExitCode> {
    let port = m
        .get_one::<u16>("port")
        .copied()
        .unwrap_or(http_server::DEFAULT_PORT);
    let owner_key_path = m
        .get_one::<String>("owner-key-file")
        .cloned()
        .unwrap_or_else(|| format!("{db_path}.owner-key"));
    http_server::serve(http_server::ServeConfig {
        db_path: db_path.to_owned(),
        port,
        monitor_json_path: m.get_one::<String>("monitor-json").cloned(),
        owner_key_path,
        board_html_path: m.get_one::<String>("board-html").cloned(),
    })
    .await
}

async fn run_serve_staff(db_path: &str, m: &ArgMatches) -> io::Result<ExitCode> {
    let port = m.get_one::<u16>("port").copied().unwrap_or(7841);
    let bind = m
        .get_one::<String>("bind")
        .map_or("127.0.0.1", String::as_str);
    let allowed_hosts = m
        .get_many::<String>("allow-host")
        .map(|vals| vals.cloned().collect())
        .unwrap_or_default();
    staff_server::serve_staff(staff_server::StaffServeConfig {
        db_path: db_path.to_owned(),
        bind_addr: format!("{bind}:{port}"),
        allowed_hosts,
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
    match read_check_rules_source(explicit_tsv, scope_flag)? {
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
    let Some(resolved_db) = resolve_coord_db_for_rules(db_path) else {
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

fn resolve_coord_db_for_rules(db_path: &str) -> Option<String> {
    if db_path != "_" && std::path::Path::new(db_path).exists() {
        return Some(db_path.to_owned());
    }
    let home = std::env::var("HOME").ok()?;
    let default_db = format!("{home}/Library/Application Support/Coord/coord.sqlite");
    std::path::Path::new(&default_db)
        .exists()
        .then_some(default_db)
}

fn read_check_rules_source(
    explicit_tsv: Option<&str>,
    scope_flag: RulesScopeFlag,
) -> io::Result<CheckRulesSource> {
    if let Some(path) = explicit_tsv {
        let raw = std::fs::read_to_string(path)?;
        return Ok(CheckRulesSource::DefaultLedger(build_waiting_tsv_payload(
            &raw, scope_flag,
        )));
    }
    if !io::stdin().is_terminal() {
        let stdin_text = read_stdin()?;
        if !stdin_text.trim().is_empty() {
            return Ok(CheckRulesSource::PipedJson(stdin_text));
        }
    }
    let home = std::env::var("HOME").map_err(|_| {
        io::Error::other(
            "usage: coord _ check-rules [--all] [--waiting-tsv PATH] [unix-seconds] (or pipe JSON on stdin)",
        )
    })?;
    let default_path = format!("{home}/coord/waiting.tsv");
    let raw = std::fs::read_to_string(&default_path).map_err(|_| {
        io::Error::other(format!(
            "no stdin JSON and default ledger missing at {default_path}; usage: coord _ check-rules [--all] [--waiting-tsv PATH]"
        ))
    })?;
    Ok(CheckRulesSource::DefaultLedger(build_waiting_tsv_payload(
        &raw, scope_flag,
    )))
}

fn build_waiting_tsv_payload(raw: &str, scope_flag: RulesScopeFlag) -> String {
    let mut obj = serde_json::json!({ "waiting_tsv": raw });
    match scope_flag {
        RulesScopeFlag::Full => {
            obj["scope"] = serde_json::json!("full");
        }
        RulesScopeFlag::Active => {
            obj["scope"] = serde_json::json!("active");
            if let Some(open_prs) = load_local_open_prs() {
                obj["open_prs"] = serde_json::json!(open_prs);
            }
        }
    }
    obj.to_string()
}

fn load_local_open_prs() -> Option<Vec<u64>> {
    let home = std::env::var("HOME").ok()?;
    let db_path = format!("{home}/.rsh-coord/work.db");
    if !std::path::Path::new(&db_path).exists() {
        return None;
    }
    let output = std::process::Command::new("sqlite3")
        .args([
            "-readonly",
            &db_path,
            "SELECT n FROM prs WHERE state='open'",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let prs: Vec<u64> = text
        .lines()
        .filter_map(|line| line.trim().parse::<u64>().ok())
        .collect();
    Some(prs)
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

#[cfg(test)]
mod tests {
    use super::{build_cli, extract_feedback_args, req_i64, req_str, var_args};

    #[test]
    fn help_lists_every_subcommand() {
        let mut cmd = build_cli();
        let help = cmd.render_help().to_string();
        for sub in [
            "mcp",
            "watch",
            "serve",
            "serve-staff",
            "staff-copy",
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
        assert!(pos5.is_empty());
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
    }
}
