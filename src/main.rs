#[cfg(target_os = "macos")]
fn main() {
    macdaddy_defaultapps::ui::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("MacDaddy Default Apps only runs on macOS.");
    std::process::exit(1);
}
