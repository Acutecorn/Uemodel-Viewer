//! Sends a model to the "UEModel Viewer Bridge" add-on running in Blender
//! (`blender/uemodel_viewer_bridge.py`).

use crate::bonenames::BoneNaming;
use crate::assets::Channels;
use eframe::egui;
use serde_json::{json, Map, Value};
use std::{
    io::{BufRead, BufReader, Write},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

/// Must match `PORT` in the add-on.
const PORT: u16 = 47821;

pub struct MaterialMaps {
    pub name: String,
    pub color: Option<PathBuf>,
    pub normal: Option<PathBuf>,
    /// Packed material map and where each one is in it.
    pub packed: Option<PathBuf>,
    pub channels: Channels,
    pub alpha_cutout: bool,
    /// Hidden in the viewer: made transparent in Blender.
    pub hidden: bool,
}

/// Blender runs in another folder, so every path has to be absolute.
fn absolute(path: &Path) -> String {
    std::path::absolute(path).unwrap_or_else(|_| path.to_owned()).to_string_lossy().into_owned()
}

/// One model file and the textures to give it.
pub struct Part {
    pub model: PathBuf,
    pub materials: Vec<MaterialMaps>,
}

fn part_value(part: &Part) -> Value {
    let materials: Map<String, Value> = part
        .materials
        .iter()
        .map(|m| {
            let maps = json!({
                "color": m.color.as_deref().map(absolute),
                "normal": m.normal.as_deref().map(absolute),
                "packed": m.packed.as_deref().map(absolute),
                "roughness": m.channels.roughness,
                "metallic": m.channels.metallic,
                "base_color_mask": m.channels.base_color_mask,
                "emission": m.channels.emission,
                "emission_tint": m.channels.emission_tint,
                "alpha_cutout": m.alpha_cutout,
                "hidden": m.hidden,
            });
            (m.name.clone(), maps)
        })
        .collect();
    json!({ "model": absolute(&part.model), "materials": materials })
}

/// A single model keeps the form that older add-ons understand.
fn request(parts: &[Part], merge_skeletons: bool, naming: Option<&BoneNaming>) -> Value {
    let mut request = match parts {
        [part] => part_value(part),
        _ => json!({
            "parts": parts.iter().map(part_value).collect::<Vec<_>>(),
            "merge_skeletons": merge_skeletons,
        }),
    };
    if let Some(naming) = naming {
        request["rename_bones"] = json!({ "left": naming.left_prefix, "right": naming.right_prefix, "align_axes": naming.align_axes });
    }
    request["app"] = "uemodel-viewer".into();
    request
}

fn exchange(address: SocketAddr, request: &Value, wait: Duration) -> Result<String, String> {
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(2)).map_err(|_| {
        "Blender is not listening. Open Blender and enable the \"UEModel Viewer Bridge\" add-on.".to_owned()
    })?;
    let lost = |e: std::io::Error| format!("Lost the connection to Blender: {e}");
    // Large models take a while to import.
    stream.set_read_timeout(Some(wait)).map_err(lost)?;
    stream.write_all(format!("{request}\n").as_bytes()).map_err(lost)?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).map_err(lost)?;
    let reply: Value = serde_json::from_str(&line).map_err(|_| "Blender closed the connection without answering.".to_owned())?;
    let message = reply["message"].as_str().unwrap_or("").to_owned();
    if reply["ok"].as_bool() == Some(true) {
        Ok(message)
    } else {
        Err(format!("Blender could not import it: {message}"))
    }
}

/// Send without blocking the UI. The result arrives on the returned channel.
pub fn send(ctx: egui::Context, parts: &[Part], merge_skeletons: bool, naming: Option<&BoneNaming>) -> Receiver<Result<String, String>> {
    let request = request(parts, merge_skeletons, naming);
    let several = parts.len() > 1;
    // Large models take a while to import.
    let wait = Duration::from_secs(180) * parts.len().max(1) as u32;
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut result = exchange(SocketAddr::from(([127, 0, 0, 1], PORT)), &request, wait);
        // An add-on from before parts finds no model in the request.
        if let Err(message) = &mut result {
            if several && message.ends_with("model file not found: .") {
                *message = "The Blender add-on is too old to take several parts. Install the new uemodel_viewer_bridge.py.".to_owned();
            }
        }
        let _ = sender.send(result);
        ctx.request_repaint();
    });
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn sends_one_line_and_reads_the_reply() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(stream.try_clone().unwrap()).read_line(&mut line).unwrap();
            stream.write_all(b"{\"ok\": true, \"message\": \"done\"}\n").unwrap();
            serde_json::from_str::<Value>(&line).unwrap()
        });
        let materials = [MaterialMaps { name: "MI_A".into(), color: Some("a.png".into()), normal: None, packed: None, channels: Channels { roughness: Some(1), metallic: Some(2), base_color_mask: Some(0), emission: Some(3), emission_tint: Some([0.2, 0.3, 0.4]), ..Channels::default() }, alpha_cutout: true, hidden: false }];
        let parts = [Part { model: "a.uemodel".into(), materials: materials.into() }];
        assert_eq!(exchange(address, &request(&parts, false, None), Duration::from_secs(5)).unwrap(), "done");
        let received = server.join().unwrap();
        assert!(Path::new(received["model"].as_str().unwrap()).is_absolute());
        assert!(received["materials"]["MI_A"]["normal"].is_null());
        assert_eq!(received["materials"]["MI_A"]["alpha_cutout"], true);
        assert_eq!(received["materials"]["MI_A"]["base_color_mask"], 0);
        assert_eq!(received["materials"]["MI_A"]["emission"], 3);
        assert_eq!(received["materials"]["MI_A"]["roughness"], 1);
        assert_eq!(received["materials"]["MI_A"]["metallic"], 2);
    }

    #[test]
    fn several_parts_are_listed_in_one_request() {
        let part = |model: &str| Part { model: model.into(), materials: Vec::new() };
        let value = request(&[part("a.uemodel"), part("b.pskx")], true, None);
        assert_eq!(value["parts"].as_array().unwrap().len(), 2);
        assert_eq!(value["merge_skeletons"], true);
        assert!(value["model"].is_null());
    }
}
