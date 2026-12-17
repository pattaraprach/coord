//! Local CLI and MCP host. The intake crate owns validation, transactions and all decisions.
mod mcp;
use std::io::{self, Write};
use std::process::ExitCode;

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<ExitCode> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let reply = match args.as_slice() {
        [path, cmd] if cmd == "mcp" => return mcp::serve(path, None, None, None).await,
        [path, cmd, option, worker, attempt, generation]
            if cmd == "mcp" && option == "--attempt" =>
        {
            let binding = mcp::Assignment::new(worker, attempt, generation)?;
            return mcp::serve(path, None, None, Some(binding)).await;
        }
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
        [path, cmd, option, worker] if cmd == "mcp" && option == "--reporter" => {
            return mcp::serve(path, Some(worker), None, None).await;
        }
        [path, cmd, option, session, generation] if cmd == "mcp" && option == "--coordinator" => {
            let binding = coord_intake::Coordinator::bind(
                session.clone(),
                generation.parse().map_err(io::Error::other)?,
            );
            return mcp::serve(path, None, Some(binding), None).await;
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
            coord_intake::check_rules(&io::read_to_string(io::stdin().lock())?, now()?)
        }
        [_, cmd, at] if cmd == "check-rules" => coord_intake::check_rules(
            &io::read_to_string(io::stdin().lock())?,
            at.parse().map_err(io::Error::other)?,
        ),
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
                "usage: coord <db> capture|resolve|inbox|inspect <receipt>|review|track|waits <unix-seconds>|tick <unix-seconds>|status|board|suggest|sync|admin|placement|ci-health [unix-seconds]|check-brief|check-rules [unix-seconds]|rotation|dispatch [unix-seconds]|mcp [--reporter ID | --coordinator SESSION GENERATION | --attempt WORKER NUMBER GENERATION]",
            ));
        }
    };
    writeln!(io::stdout().lock(), "{}", reply.json())?;
    Ok(if reply.succeeded() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn now() -> io::Result<i64> {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?;
    i64::try_from(elapsed.as_secs()).map_err(io::Error::other)
}
