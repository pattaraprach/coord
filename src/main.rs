//! Local CLI and MCP host. The intake crate owns validation, transactions and all decisions.
mod http_server;
mod mcp;
use std::io::{self, IsTerminal as _, Write};
use std::process::ExitCode;

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<ExitCode> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let Some(code) = try_run_mcp(args.as_slice()).await? {
        return Ok(code);
    }
    if let [path, cmd, rest @ ..] = args.as_slice()
        && cmd == "watch"
    {
        return run_watch(path, rest).await;
    }
    if let [path, cmd, rest @ ..] = args.as_slice()
        && cmd == "serve"
    {
        return run_serve(path, rest).await;
    }
    if let [path, cmd, rest @ ..] = args.as_slice()
        && cmd == "feedback"
    {
        return run_feedback(path, rest).await;
    }
    let reply = dispatch_command(args.as_slice()).await?;
    writeln!(io::stdout().lock(), "{}", reply.json())?;
    Ok(if reply.succeeded() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

async fn try_run_mcp(args: &[String]) -> io::Result<Option<ExitCode>> {
    match args {
        [path, cmd] if cmd == "mcp" => Ok(Some(mcp::serve(path, None, None, None).await?)),
        [path, cmd, option, worker, attempt, generation]
            if cmd == "mcp" && option == "--attempt" =>
        {
            let binding = mcp::Assignment::new(worker, attempt, generation)?;
            Ok(Some(mcp::serve(path, None, None, Some(binding)).await?))
        }
        [path, cmd, option, worker] if cmd == "mcp" && option == "--reporter" => {
            Ok(Some(mcp::serve(path, Some(worker), None, None).await?))
        }
        [path, cmd, option, session, generation] if cmd == "mcp" && option == "--coordinator" => {
            let binding = coord_intake::Coordinator::bind(
                session.clone(),
                generation.parse().map_err(io::Error::other)?,
            );
            Ok(Some(mcp::serve(path, None, Some(binding), None).await?))
        }
        _ => Ok(None),
    }
}

async fn dispatch_command(args: &[String]) -> io::Result<coord_intake::Reply> {
    Ok(match args {
        [path, cmd] if cmd == "dispatch" => {
            coord_intake::dispatch(path, now()?, &io::read_to_string(io::stdin().lock())?).await
        }
        [path, cmd, at] if cmd == "dispatch" => {
            coord_intake::dispatch(
                path,
                at.parse().map_err(io::Error::other)?,
                &io::read_to_string(io::stdin().lock())?,
            )
            .await
        }
        [path, cmd] if cmd == "admin" => {
            coord_intake::administer(path, &io::read_to_string(io::stdin().lock())?).await
        }
        [_, cmd] if cmd == "placement" => {
            coord_intake::placement(&io::read_to_string(io::stdin().lock())?)
        }
        [_, cmd] if cmd == "ci-health" => {
            coord_intake::ci_health(&io::read_to_string(io::stdin().lock())?, now()?)
        }
        [_, cmd, at] if cmd == "ci-health" => coord_intake::ci_health(
            &io::read_to_string(io::stdin().lock())?,
            at.parse().map_err(io::Error::other)?,
        ),
        [_, cmd] if cmd == "check-brief" => {
            coord_intake::check_brief(&io::read_to_string(io::stdin().lock())?)
        }
        [_, cmd] if cmd == "check-rules" => {
            let payload = read_check_rules_input(None)?;
            coord_intake::check_rules(&payload, now()?)
        }
        [_, cmd, arg] if cmd == "check-rules" => {
            if let Ok(ts) = arg.parse::<i64>() {
                let payload = read_check_rules_input(None)?;
                coord_intake::check_rules(&payload, ts)
            } else {
                let payload = read_check_rules_input(Some(arg))?;
                coord_intake::check_rules(&payload, now()?)
            }
        }
        [_, cmd, flag, path] if cmd == "check-rules" && flag == "--waiting-tsv" => {
            let payload = read_check_rules_input(Some(path))?;
            coord_intake::check_rules(&payload, now()?)
        }
        [_, cmd] if cmd == "launchd-plist" => {
            coord_intake::launchd_plist(&io::read_to_string(io::stdin().lock())?)
        }
        [path, cmd, repo] if cmd == "gh-sync" => coord_intake::gh_sync(path, repo, now()?).await,
        [path, cmd, repo, sha] if cmd == "gh-deployed" => {
            coord_intake::gh_deployed(path, repo, sha, now()?).await
        }
        _ => dispatch_core_command(args).await?,
    })
}

async fn dispatch_core_command(args: &[String]) -> io::Result<coord_intake::Reply> {
    Ok(match args {
        [path, cmd] if cmd == "rotation" => coord_intake::rotation(path).await,
        [path, cmd] if cmd == "suggest" => {
            coord_intake::suggest(path, &io::read_to_string(io::stdin().lock())?).await
        }
        [path, cmd] if cmd == "sync" => {
            coord_intake::sync(path, &io::read_to_string(io::stdin().lock())?).await
        }
        [path, cmd] if cmd == "board" => coord_intake::board(path).await,
        [path, cmd] if cmd == "status" => coord_intake::status(path).await,
        [path, cmd, now] if cmd == "tick" => {
            coord_intake::tick(path, now.parse().map_err(io::Error::other)?).await
        }
        [path, cmd] if cmd == "capture" => {
            coord_intake::capture(path, &io::read_to_string(io::stdin().lock())?).await
        }
        [path, cmd] if cmd == "resolve" => {
            coord_intake::resolve(path, &io::read_to_string(io::stdin().lock())?).await
        }
        [path, cmd] if cmd == "review" => {
            coord_intake::review(path, &io::read_to_string(io::stdin().lock())?).await
        }
        [path, cmd] if cmd == "track" => {
            coord_intake::track(path, &io::read_to_string(io::stdin().lock())?).await
        }
        [path, cmd, now] if cmd == "waits" => {
            coord_intake::waits(path, now.parse().map_err(io::Error::other)?).await
        }
        [path, cmd] if cmd == "inbox" => coord_intake::inbox(path).await,
        [path, cmd, id] if cmd == "inspect" => {
            coord_intake::inspect(path, id.parse().map_err(io::Error::other)?).await
        }
        _ => {
            return Err(io::Error::other(
                "usage: coord <db> capture|resolve|inbox|inspect <receipt>|review|track|waits <unix-seconds>|tick <unix-seconds>|status|board|suggest|sync|admin|placement|ci-health [unix-seconds]|check-brief|check-rules [unix-seconds]|launchd-plist|gh-sync <owner/repo>|gh-deployed <owner/repo> <sha>|watch --repo <owner/repo> [--interval 60] [--once] [--max-cycles N] [--monitor-json PATH] [--waiting-tsv PATH]|rotation|dispatch [unix-seconds]|mcp [--reporter ID | --coordinator SESSION GENERATION | --attempt WORKER NUMBER GENERATION]",
            ));
        }
    })
}

async fn run_watch(db_path: &str, flags: &[String]) -> io::Result<ExitCode> {
    let config = parse_watch_flags(db_path, flags)?;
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
    Ok(if reply.succeeded() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn parse_watch_flags(db_path: &str, flags: &[String]) -> io::Result<coord_intake::WatchConfig> {
    let mut repo = None;
    let mut interval_secs = 60_u64;
    let mut once = false;
    let mut max_cycles = None;
    let mut monitor_json_path = None;
    let mut waiting_tsv_path = None;
    let mut i = 0_usize;
    while i < flags.len() {
        match flags[i].as_str() {
            "--repo" => {
                repo = Some(next_flag_value(flags, &mut i, "--repo")?);
            }
            "--interval" => {
                let raw = next_flag_value(flags, &mut i, "--interval")?;
                interval_secs = raw.parse().map_err(io::Error::other)?;
            }
            "--once" => {
                once = true;
            }
            "--max-cycles" => {
                let raw = next_flag_value(flags, &mut i, "--max-cycles")?;
                max_cycles = Some(raw.parse().map_err(io::Error::other)?);
            }
            "--monitor-json" => {
                monitor_json_path = Some(next_flag_value(flags, &mut i, "--monitor-json")?);
            }
            "--waiting-tsv" => {
                waiting_tsv_path = Some(next_flag_value(flags, &mut i, "--waiting-tsv")?);
            }
            other => {
                return Err(io::Error::other(format!("unknown watch option: {other}")));
            }
        }
        i += 1;
    }
    let repo = repo.ok_or_else(|| io::Error::other("watch requires --repo <owner/repo>"))?;
    let mode = if once {
        coord_intake::WatchMode::Once
    } else {
        coord_intake::WatchMode::Continuous { max_cycles }
    };
    let mut config = coord_intake::WatchConfig::new(db_path.to_owned(), repo, mode);
    config.interval_secs = interval_secs;
    config.monitor_json_path = monitor_json_path;
    config.waiting_tsv_path = waiting_tsv_path;
    Ok(config)
}

fn next_flag_value(flags: &[String], index: &mut usize, name: &str) -> io::Result<String> {
    *index += 1;
    flags
        .get(*index)
        .cloned()
        .ok_or_else(|| io::Error::other(format!("missing value for {name}")))
}

async fn run_serve(db_path: &str, flags: &[String]) -> io::Result<ExitCode> {
    let mut port = 6767_u16;
    let mut monitor_json_path = None;
    let mut owner_key_path = format!("{db_path}.owner-key");
    let mut board_html_path = None;
    let mut i = 0_usize;
    while i < flags.len() {
        match flags[i].as_str() {
            "--port" => {
                let raw = next_flag_value(flags, &mut i, "--port")?;
                port = raw.parse().map_err(io::Error::other)?;
            }
            "--monitor-json" => {
                monitor_json_path = Some(next_flag_value(flags, &mut i, "--monitor-json")?);
            }
            "--owner-key-file" => {
                owner_key_path = next_flag_value(flags, &mut i, "--owner-key-file")?;
            }
            "--board-html" => {
                board_html_path = Some(next_flag_value(flags, &mut i, "--board-html")?);
            }
            other => {
                return Err(io::Error::other(format!("unknown serve option: {other}")));
            }
        }
        i += 1;
    }
    http_server::serve(http_server::ServeConfig {
        db_path: db_path.to_owned(),
        port,
        monitor_json_path,
        owner_key_path,
        board_html_path,
    })
    .await
}

async fn run_feedback(db_path: &str, flags: &[String]) -> io::Result<ExitCode> {
    let mut monitor_json_path = Some(format!("{db_path}.monitor.json"));
    let mut positional = Vec::new();
    let mut i = 0_usize;
    while i < flags.len() {
        if flags[i] == "--monitor-json" {
            monitor_json_path = Some(next_flag_value(flags, &mut i, "--monitor-json")?);
        } else {
            positional.push(flags[i].clone());
        }
        i += 1;
    }
    let reply =
        coord_intake::feedback(db_path, &positional, monitor_json_path.as_deref(), now()?).await;
    writeln!(io::stdout().lock(), "{}", reply.json())?;
    Ok(if reply.succeeded() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn read_check_rules_input(explicit_tsv: Option<&str>) -> io::Result<String> {
    if let Some(path) = explicit_tsv {
        let raw = std::fs::read_to_string(path)?;
        return Ok(serde_json::json!({ "waiting_tsv": raw }).to_string());
    }
    if !io::stdin().is_terminal() {
        let stdin_text = io::read_to_string(io::stdin().lock())?;
        if !stdin_text.trim().is_empty() {
            return Ok(stdin_text);
        }
    }
    let home = std::env::var("HOME").map_err(|_| {
        io::Error::other(
            "usage: coord _ check-rules [--waiting-tsv PATH | unix-seconds] (or pipe JSON on stdin)",
        )
    })?;
    let default_path = format!("{home}/coord/waiting.tsv");
    let raw = std::fs::read_to_string(&default_path).map_err(|_| {
        io::Error::other(format!(
            "no stdin JSON and default ledger missing at {default_path}; usage: coord _ check-rules [--waiting-tsv PATH]"
        ))
    })?;
    Ok(serde_json::json!({ "waiting_tsv": raw }).to_string())
}

fn now() -> io::Result<i64> {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?;
    i64::try_from(elapsed.as_secs()).map_err(io::Error::other)
}
