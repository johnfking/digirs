#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

mod app;
mod browser;
mod audio;
mod cw;
mod domino_varicode;
mod dominoex;
mod dsp;
mod fec;
mod fsq;
mod ifk;
mod ifkp;
mod mfsk;
mod mfsk_varicode;
mod flex;
mod navtex;
mod netaudio;
mod olivia;
mod packet;
mod psk31;
mod qsolog;
mod rig;
mod rtty;
mod thor;
mod throb;
mod varicode_table;
mod waterfall;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1200.0, 780.0])
            .with_min_inner_size([860.0, 560.0])
            .with_title("DigiRS")
            .with_icon(eframe::egui::IconData { rgba: include_bytes!("../assets/icon-128.rgba").to_vec(), width: 128, height: 128 }),
        ..Default::default()
    };
    eframe::run_native("DigiRS", options, Box::new(|cc| Box::new(app::App::new(cc))))
}
