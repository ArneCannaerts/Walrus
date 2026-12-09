//! Talks to a running host: `probe status|reload|pause|resume|quit`.

fn main() {
    let client = walrus_ipc::Client::default();
    let result = match std::env::args().nth(1).as_deref() {
        Some("reload") => client.reload().map(|()| "reloaded".to_owned()),
        Some("pause") => client.set_paused(true).map(|()| "paused".to_owned()),
        Some("resume") => client.set_paused(false).map(|()| "resumed".to_owned()),
        Some("quit") => client.quit().map(|()| "quitting".to_owned()),
        Some("status") | None => client.status().map(|s| format!("{s:#?}")),
        Some(other) => {
            eprintln!("unknown command {other:?}");
            std::process::exit(2);
        }
    };
    match result {
        Ok(text) => println!("{text}"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}
