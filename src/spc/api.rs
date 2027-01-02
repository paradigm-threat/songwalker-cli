//! Small upload API for SPC conversion.

use super::convert::convert_spc;
use std::io::Read;
use tiny_http::{Header, Method, Response, Server, StatusCode};

pub fn serve(addr: &str) -> Result<(), String> {
    let server = Server::http(addr).map_err(|error| error.to_string())?;
    println!("SPC converter listening on http://{addr}");
    for mut request in server.incoming_requests() {
        let response = if request.method() == &Method::Post && request.url().starts_with("/convert") {
            let mut body = Vec::new();
            let _ = request.as_reader().take(16 * 1024 * 1024 + 1).read_to_end(&mut body);
            if body.len() > 16 * 1024 * 1024 {
                json_error(413, "Upload exceeds 16 MiB")
            } else {
                let filename = request
                    .headers()
                    .iter()
                    .find(|header| header.field.equiv("X-Filename"))
                    .map(|header| header.value.as_str().to_ascii_lowercase())
                    .unwrap_or_default();
                if filename.ends_with(".rom") || filename.ends_with(".sfc") || filename.ends_with(".smc") || looks_like_rom(&body) {
                    json_error(400, "ROM images are not converted; upload an SPC dump or an RSN pack")
                } else {
                    match convert_upload(&body, &filename) {
                        Ok(converted) => {
                            let payload = serde_json::json!({
                                "report": converted.report,
                                "archive_base64": base64::Engine::encode(
                                    &base64::engine::general_purpose::STANDARD,
                                    converted.archive
                                )
                            });
                            Response::from_string(payload.to_string()).with_status_code(StatusCode(200)).with_header(
                                Header::from_bytes("Content-Type", "application/json").unwrap(),
                            )
                        }
                        Err(error) => json_error(422, &error),
                    }
                }
            }
        } else if request.method() == &Method::Get && request.url() == "/health" {
            Response::from_string("{\"ok\":true}").with_header(
                Header::from_bytes("Content-Type", "application/json").unwrap(),
            )
        } else {
            json_error(404, "POST /convert with an SPC body")
        };
        let _ = request.respond(response);
    }
    Ok(())
}

fn looks_like_rom(body: &[u8]) -> bool {
    body.starts_with(b"SNES") && !body.starts_with(b"SNES-SPC700")
}

fn convert_upload(body: &[u8], filename: &str) -> Result<super::convert::Converted, String> {
    if body.starts_with(b"SNES-SPC700 Sound File Data v0.30") {
        return convert_spc(body, None, Vec::new());
    }
    if body.starts_with(b"KSPC") {
        let converted = crate::chip_score::convert_bytes(body, "set.sp2", 0, None)?;
        return Ok(super::convert::Converted {
            archive: converted.archive,
            report: super::convert::ConvertReport {
                game: converted.report.game,
                song: converted.report.song,
                seconds: converted.report.seconds,
                samples: Vec::new(),
                note_events: converted.report.note_events,
                transcribed: converted.report.note_events > 0,
                halted: false,
                halt_pc: 0,
                halt_opcode: 0,
                archive_bytes: 0,
                siblings: Vec::new(),
            },
        });
    }
    let suffix = if filename.ends_with(".rsn") || filename.ends_with(".rar") || body.starts_with(b"Rar!") {
        ".rsn"
    } else if filename.ends_with(".zip") || body.starts_with(b"PK") {
        ".zip"
    } else {
        return Err("POST an SPC snapshot, RSN pack, or zip of SPC dumps to /convert".into());
    };
    let path = std::env::temp_dir().join(format!("songwalker-spc-upload-{}{suffix}", std::process::id()));
    std::fs::write(&path, body).map_err(|error| error.to_string())?;
    let result = super::convert::convert_path(&path, None);
    let _ = std::fs::remove_file(&path);
    result
}

fn json_error(status: u16, message: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    Response::from_string(format!("{{\"error\":{}}}", serde_json::to_string(message).unwrap_or_else(|_| "\"error\"".into())))
        .with_status_code(StatusCode(status))
        .with_header(Header::from_bytes("Content-Type", "application/json").unwrap())
}
