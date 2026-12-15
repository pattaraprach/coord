//! Local CLI and MCP host. The intake crate owns validation, transactions and all decisions.
mod mcp;
use std::io::{self, Write};
use std::process::ExitCode;

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<ExitCode> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let reply = match args.as_slice() {
        [path, cmd] if cmd == "mcp" => return mcp::serve(path, None, None).await,
        [path, cmd, option, worker] if cmd == "mcp" && option == "--reporter" => {
            return mcp::serve(path, Some(worker), None).await;
        }
        [path, cmd, option, session, generation] if cmd == "mcp" && option == "--coordinator" => {
            let binding = coord_intake::Coordinator::bind(
                session.clone(),
                generation.parse().map_err(io::Error::other)?,
            );
            return mcp::serve(path, None, Some(binding)).await;
        }
        [path, cmd] if cmd == "admin" => {
            coord_intake::administer(path, &io::read_to_string(io::stdin().lock())?).await
        }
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
                "usage: coord <db> capture|resolve|inbox|inspect <receipt>|review|track|waits <unix-seconds>|tick <unix-seconds>|status|board|suggest|sync|admin|rotation|mcp [--reporter ID | --coordinator SESSION GENERATION]",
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
