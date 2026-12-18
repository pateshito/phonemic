//! Interacción por terminal para el modo sin interfaz (`--headless`).

use std::io::{BufRead, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use phonemic_crypto::format_sas;
use phonemic_net::PairingPrompt;

/// Hay una pregunta abierta en la terminal: la línea de estado no debe taparla.
static PROMPT_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn prompt_active() -> bool {
    PROMPT_ACTIVE.load(Ordering::Relaxed)
}

/// Muestra el código de emparejamiento y pregunta al usuario.
///
/// Con `auto_accept` acepta solo (inseguro; solo para pruebas). Sin terminal
/// interactiva (p. ej. como servicio de systemd) rechaza.
pub async fn handle_pairing(prompt: PairingPrompt, auto_accept: bool) {
    let code = format_sas(prompt.sas);
    eprintln!();
    eprintln!("┌──────────────────────────────────────────────┐");
    eprintln!("│  Emparejar con \"{}\"", prompt.peer_name);
    eprintln!("│  Código:  {code}");
    eprintln!("│  Huella:  {}", prompt.fingerprint);
    eprintln!("└──────────────────────────────────────────────┘");
    if !prompt.needs_answer {
        eprintln!("Este PC ya conoce a ese celular: confirma en el celular que ve el código {code}.");
        return;
    }
    let accepted = if auto_accept {
        eprintln!("Aceptado automáticamente (--accept-new).");
        true
    } else if !std::io::stdin().is_terminal() {
        eprintln!("Sin terminal interactiva: rechazado. Usa --accept-new o empareja desde la interfaz.");
        false
    } else {
        PROMPT_ACTIVE.store(true, Ordering::Relaxed);
        let answer = tokio::task::spawn_blocking(move || {
            eprintln!("¿El celular muestra el mismo código {code}?");
            eprint!("Escribe s y presiona Enter para aceptar (cualquier otra cosa rechaza): ");
            let _ = std::io::stderr().flush();
            let mut line = String::new();
            let _ = std::io::stdin().lock().read_line(&mut line);
            matches!(line.trim().to_lowercase().as_str(), "s" | "si" | "sí" | "y" | "yes")
        })
        .await
        .unwrap_or(false);
        PROMPT_ACTIVE.store(false, Ordering::Relaxed);
        answer
    };
    if accepted {
        eprintln!("Aceptado en el PC. Si todavía no lo hiciste, toca \"Sí, coincide\" en el celular.");
    } else {
        eprintln!("Emparejamiento rechazado.");
    }
    let _ = prompt.reply.send(accepted);
}
