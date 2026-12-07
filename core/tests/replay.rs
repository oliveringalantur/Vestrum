//! An independent oracle for field-level revision under arbitrary arrival order.
//! Distinct subject matter prevents an itinerary-specific implementation from passing.
use vestrum_core::Desk;
#[test]
fn partial_amendments_preserve_unmentioned_fields_in_all_arrival_orders() {
    let events = [
        ("open", "", "Amount: EUR 80\nDeadline: 12 January"),
        ("rate", "open", "Amount: EUR 95"),
        ("date", "rate", "Deadline: 19 January"),
        ("dispute", "", "Amount: EUR 90"),
    ];
    let raw = events.iter().enumerate().map(|(i,(id,parent,fields))| {
        let reply = if parent.is_empty(){String::new()}else{format!("In-Reply-To: <{parent}@example.test>\n")};
        let revision = if parent.is_empty(){""}else{"Revision: Replaces prior details\n"};
        format!("From: fees@example.test\nMessage-ID: <{id}@example.test>\nDate: {} Dec 2026 10:00:00 +0000\n{reply}Subject: Membership terms\n\nReference: MEMBER-82\n{revision}{fields}\n",i+1)
    }).collect::<Vec<_>>();
    let mut replays = 0;
    for a in 0..4 {
        for b in 0..4 {
            for c in 0..4 {
                for d in 0..4 {
                    let order = [a, b, c, d];
                    if (0..4).any(|i| order[i + 1..].contains(&order[i])) {
                        continue;
                    }
                    let mut engine = Desk::new();
                    for index in order {
                        engine.import(raw[index].as_bytes(), false, true).unwrap();
                    }
                    let key = "fees@example.test · MEMBER-82";
                    let amounts = engine.answer(key, "Amount", "Local");
                    assert_eq!(amounts.status, "conflict");
                    assert_eq!(
                        amounts.rows[0]
                            .active
                            .iter()
                            .map(|s| s.value.as_str())
                            .collect::<Vec<_>>(),
                        ["EUR 95", "EUR 90"]
                    );
                    let dates = engine.answer(key, "Deadline", "Local");
                    assert_eq!(dates.rows[0].active[0].value, "19 January");
                    assert_eq!(dates.rows[0].prior[0].value, "12 January");
                    replays += 1;
                }
            }
        }
    }
    assert_eq!(replays, 24);
}

#[test]
fn an_unrepresentable_second_reference_cannot_silently_disappear() {
    let second = "x".repeat(241);
    let raw = format!(
        "From: fees@example.test\nSubject: Mixed invoices\n\nReference: MEMBER-82\nAmount: EUR 80\nReference: {second}\nAmount: EUR 95\n"
    );
    let mut desk = Desk::new();
    desk.import(raw.as_bytes(), false, true).unwrap();
    assert!(desk.snapshot()["files"].as_array().unwrap().is_empty());
}
