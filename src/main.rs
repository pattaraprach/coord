//! Local fixture runner. The intake crate owns validation, transactions and all decisions.
use std::io::{self, Write};
use std::process::ExitCode;

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<ExitCode> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let reply = match args.as_slice() {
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
                "usage: coord <db> capture|resolve|inbox|inspect <receipt>|review|track|waits <unix-seconds>",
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
