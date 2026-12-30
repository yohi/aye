//! 端末復元の確認用。引数: main(本体でpanic) / worker(別スレッドでpanic)
fn main() -> std::io::Result<()> {
    let worker = std::env::args().nth(1).as_deref() == Some("worker");
    aye::tui::with_terminal(|t| {
        t.draw(|f| f.render_widget("probe", f.area()))?;
        if !worker {
            panic!("probe main")
        }
        let _ = std::thread::spawn(|| panic!("probe worker")).join();
        std::thread::sleep(std::time::Duration::from_secs(2));
        Ok(())
    })
}
