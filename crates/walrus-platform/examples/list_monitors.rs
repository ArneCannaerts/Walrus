//! Prints every monitor as the engine sees it, plus the desktop host window.
fn main() {
    walrus_platform::enable_per_monitor_dpi_awareness();
    match walrus_platform::monitors::enumerate_monitors() {
        Ok(list) => {
            for m in list {
                println!("{m:#?}");
            }
        }
        Err(e) => eprintln!("error: {e}"),
    }
    match walrus_platform::desktop::DesktopHost::find() {
        Ok(d) => println!("desktop host: {}", d.describe()),
        Err(e) => eprintln!("desktop host: {e}"),
    }
}
