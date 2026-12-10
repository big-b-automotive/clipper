//! Embeds the icons and the name Windows shows for the program. Ids match `ui::icon_id`;
//! Explorer and Task Manager show the lowest id, so the logo is 1.

fn main() {
    println!("cargo:rerun-if-changed=icons");
    println!("cargo:rerun-if-changed=../clipper-app/icons/icon.ico");
    let mut res = tauri_winres::WindowsResource::new();
    res.set_icon_with_id("../clipper-app/icons/icon.ico", "1")
        .set_icon_with_id("icons/recording.ico", "2")
        .set_icon_with_id("icons/paused.ico", "3")
        .set("ProductName", "Clipper")
        .set("FileDescription", "Clipper recorder");
    res.compile().expect("embed icons");
}
