use super::{cli, fixture, inbox, rejected, run};
use serde_json::{Value, json};

fn group() -> Value {
    json!({"key":"comparison","revision":1,"kind":"request","title":"Compare design options",
 "outcomes":["Three mockups","Compare the options"],"related":["W42"],
 "evidence":[{"receipt":1,"role":"ask","quote":"three mockups, compare them"}]})
}

#[test]
fn suggestions_are_private_replayable_and_retired_by_resolution() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("private.sqlite");
    fixture(db, 1, "capture");
    let before = inbox(db);
    let batch = json!({"source":"demo","items":[group()]});
    assert_eq!(run(db, "suggest", &batch)["saved"], 1);
    assert_eq!(run(db, "suggest", &batch)["saved"], 0);
    assert_eq!(
        run(db, "board", &Value::Null)["suggestions"][0]["title"],
        "Compare design options"
    );
    assert_eq!(before, inbox(db));
    assert!(
        !run(db, "status", &Value::Null)
            .to_string()
            .contains("Compare design")
    );
    let mut changed = batch;
    changed["items"][0]["title"] = json!("New wording");
    rejected(&cli(db, &["suggest"], &changed, None));
    changed["items"][0]["revision"] = json!(2);
    assert_eq!(run(db, "suggest", &changed)["saved"], 1);
    fixture(db, 1, "resolve");
    assert_eq!(run(db, "board", &Value::Null)["suggestions"], json!([]));
    changed["items"][0]["revision"] = json!(3);
    rejected(&cli(db, &["suggest"], &changed, None));
}

#[test]
fn invented_quotes_unknown_authority_and_wrong_source_cannot_publish() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("private.sqlite");
    fixture(db, 1, "capture");
    for target in ["quote", "receipt", "actor", "source"] {
        let mut bad = group();
        bad["key"] = json!("attempt");
        let mut batch = json!({"source":"demo","items":[group(),bad]});
        match target {
            "quote" => batch["items"][1]["evidence"][0]["quote"] = json!("never said"),
            "receipt" => batch["items"][1]["evidence"][0]["receipt"] = json!(99),
            "actor" => batch["items"][1]["approved"] = json!(true),
            _ => batch["source"] = json!("worker"),
        }
        rejected(&cli(db, &["suggest"], &batch, None));
        assert_eq!(run(db, "board", &Value::Null)["suggestions"], json!([]));
    }
}
