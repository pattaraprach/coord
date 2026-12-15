use super::{invoke, issue};
use serde_json::{Value, json};
use std::path::Path;
use tear_host::Failure;

fn dispatch(dir: &Path, input: &Value) -> Result<Value, Failure> {
    invoke(dir, &["dispatch", "100"], Some(input))
}

pub(super) fn prepare(dir: &Path) -> Result<(), Failure> {
    for (command, input) in [
        ("capture", include_str!("../../fixtures/1-capture.json")),
        ("resolve", include_str!("../../fixtures/1-resolve.json")),
    ] {
        invoke(
            dir,
            &[command],
            Some(&serde_json::from_str(input).map_err(issue)?),
        )?;
    }
    let track = |input: &Value| invoke(dir, &["track"], Some(input));
    let mut item: Value =
        serde_json::from_str(include_str!("../../fixtures/wait.json")).map_err(issue)?;
    for (id, deliverable) in [
        ("board:42", "Approved implementation"),
        ("board:43", "Comparison"),
    ] {
        item["id"] = json!(id);
        item["deliverable"] = json!(deliverable);
        track(&item)?;
        track(
            &json!({"kind":"confirm","actor":"owner","id":id,"repo":"demo/design","prs":[11,12,13]}),
        )?;
        track(
            &json!({"kind":"approve","actor":"owner","id":id,"revision":1,"subject":"preview-b:v2"}),
        )?;
    }
    for pr in [11, 12, 13] {
        track(
            &json!({"kind":"observe","actor":"source","repo":"demo/design","pr":pr,"seq":1,"state":"merged"}),
        )?;
    }
    dispatch(
        dir,
        &json!({"kind":"host","host":"mac","observed_at":100,"slots":1,"free_mb":4096,"cpu_idle":80}),
    )?;
    for id in ["board:42", "board:43"] {
        dispatch(
            dir,
            &json!({"kind":"enqueue","id":id,"memory_mb":256,"cpu":15}),
        )?;
    }
    Ok(())
}

pub(super) fn claim(dir: &Path, n: u8) -> Result<Value, Failure> {
    dispatch(
        dir,
        &json!({"kind":"claim","host":"mac","worker":format!("w{n}"),"action":format!("a{n}")}),
    )
}

pub(super) fn status(dir: &Path) -> Result<Value, Failure> {
    dispatch(dir, &json!({"kind":"status"}))
}

pub(super) fn check_reply(winner: &mut Option<u8>, n: u8, reply: &Value) -> Result<usize, Failure> {
    let assigned = reply
        .get("assignment")
        .ok_or_else(|| issue("missing claim result"))?;
    if assigned.is_null() {
        if *winner == Some(n) {
            return Err(Failure::assert("lost-replayed-grant", format!("w{n}")));
        }
        return Ok(0);
    }
    if winner.is_some_and(|prior| prior != n)
        || !reply["replayed"].is_boolean()
        || assigned["id"] != "board:42"
        || assigned["worker"] != format!("w{n}")
        || assigned["action"] != format!("a{n}")
        || assigned["attempt"] != 1
        || assigned["generation"] != 1
    {
        return Err(Failure::assert(
            "one-grant-per-slot",
            format!("winner={winner:?}, w{n} got {reply}"),
        ));
    }
    *winner = Some(n);
    Ok(usize::from(reply["replayed"] == false))
}

pub(super) fn check_status(winner: Option<u8>, view: &Value) -> Result<(), Failure> {
    let host = &view["hosts"][0];
    let Some(worker) = winner else {
        return Err(Failure::assert(
            "eligible-work-not-claimed",
            format!("{view}"),
        ));
    };
    let claimed = &view["queue"][0];
    let waiting = &view["queue"][1];
    if claimed["id"] != "board:42"
        || claimed["worker"] != format!("w{worker}")
        || claimed["state"] != "claimed"
        || waiting["id"] != "board:43"
        || waiting["state"] != "queued"
        || host["reserved"] != 1
        || host["reserved_mb"] != 256
        || host["reserved_cpu"] != 15
    {
        return Err(Failure::assert(
            "one-reservation-per-slot",
            format!("winner={winner:?}, status={view}"),
        ));
    }
    Ok(())
}
