//! Desktop scale probe. Run in release mode. Descriptive, not a mobile SLA.
use std::time::Instant;
use vestrum_core::Desk;
fn main() {
    let mut desk = Desk::new();
    let line = "This ordinary correspondence describes a delivery, an invoice and a pending appointment.\n\n";
    let body = line.repeat(680);
    let mut bytes = 0;
    for id in 0..128 {
        let eml = format!(
            "From: sender{id}@example.test\nSubject: Letter {id}\n\n{body}Please collect parcel REF-{id} at the north desk.\n"
        );
        desk.import(eml.as_bytes(), false, true).unwrap();
        bytes += eml.len();
    }
    for query in ["north desk", "REF-78", "missing subject"] {
        let mut ms = Vec::new();
        for _ in 0..3 {
            let start = Instant::now();
            let response = desk.passages(query);
            std::hint::black_box(response);
            ms.push(start.elapsed().as_millis());
        }
        println!("{bytes} bytes, 128 reviewed messages, {query:?}, elapsed ms {ms:?}");
    }
}
