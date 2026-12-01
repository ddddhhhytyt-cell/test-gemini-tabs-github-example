use eframe::egui;
use rand::RngExt;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

struct Square {
    text: String,
    color: egui::Color32,
}

impl Square {
    fn new_random() -> Self {
        let mut rng = rand::rng();
        const CHARSET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
        let text = (0..5)
            .map(|_| CHARSET[rng.random_range(0..CHARSET.len())] as char)
            .collect();
        let colors = [
            [59, 130, 246],
            [16, 185, 129],
            [245, 158, 11],
            [239, 68, 68],
            [139, 92, 246],
            [236, 72, 153],
            [14, 165, 233],
            [249, 115, 22],
        ];
        let color = colors[rng.random_range(0..colors.len())];

        Self {
            text,
            color: egui::Color32::from_rgb(color[0], color[1], color[2]),
        }
    }
}

struct WebApp {
    squares: Vec<Square>,
}

impl Default for WebApp {
    fn default() -> Self {
        Self {
            squares: (0..8).map(|_| Square::new_random()).collect(),
        }
    }
}

impl eframe::App for WebApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ui.horizontal(|ui| {
            if ui.button("+ Добавить квадрат").clicked() {
                self.squares.push(Square::new_random());
            }
            if ui.button("Перемешать").clicked() {
                let mut rng = rand::rng();
                for index in 0..self.squares.len() {
                    let other = rng.random_range(index..self.squares.len());
                    self.squares.swap(index, other);
                }
            }
        });
        ui.separator();
        ui.heading("Квадраты между окнами");
        ui.label("Веб-версия: добавление и перемешивание квадратов.");
        ui.add_space(12.0);
        ui.horizontal_wrapped(|ui| {
            for square in &self.squares {
                let text = egui::RichText::new(&square.text)
                    .monospace()
                    .size(19.0)
                    .color(egui::Color32::WHITE);
                ui.add_sized([92.0, 92.0], egui::Button::new(text).fill(square.color));
            }
        });
    }
}

#[wasm_bindgen(start)]
pub fn start() {
    wasm_bindgen_futures::spawn_local(async {
        let canvas = web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.get_element_by_id("app_canvas"))
            .expect("app_canvas element not found")
            .dyn_into::<web_sys::HtmlCanvasElement>()
            .expect("app_canvas must be a canvas element");

        let result = eframe::WebRunner::new()
            .start(
                canvas,
                eframe::WebOptions::default(),
                Box::new(|_cc| Ok(Box::new(WebApp::default()))),
            )
            .await;
        if let Err(error) = result {
            web_sys::console::error_1(&error);
        }
    });
}
