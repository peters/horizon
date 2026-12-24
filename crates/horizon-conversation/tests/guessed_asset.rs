//! The mark of a guessed picture stays on this computer (`CONV-194`).

use horizon_conversation::AssetRef;

#[test]
fn the_guess_mark_changes_no_identity_and_is_not_on_the_wire() {
    let sent = AssetRef::new("/home/demo/out/pad.png");
    let guess = sent.clone().into_guess();
    assert!(guess.is_guess() && !sent.is_guess());
    assert_eq!(guess, sent);

    let wire = serde_json::to_string(&guess).expect("serialize");
    assert_eq!(wire, "\"/home/demo/out/pad.png\"");
    let read: AssetRef = serde_json::from_str(&wire).expect("deserialize");
    assert!(!read.is_guess());
    assert_eq!(read, sent);
}
