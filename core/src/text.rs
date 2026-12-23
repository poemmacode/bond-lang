//! Utilidades de texto: normalizar idiomas y detectar traducciones degeneradas.

/// Convierte «English», «en-US», «EN» … en «en».
pub fn normalize_lang(s: &str) -> String {
    let l = s.trim().to_lowercase();
    let named = match l.as_str() {
        "english" | "inglés" | "ingles" => Some("en"),
        "spanish" | "español" | "espanol" | "castilian" => Some("es"),
        "portuguese" => Some("pt"),
        "french" => Some("fr"),
        "german" => Some("de"),
        "italian" => Some("it"),
        _ => None,
    };
    if let Some(c) = named {
        return c.to_string();
    }
    l.split(['-', '_']).next().unwrap_or("").to_string()
}

/// Algunos paquetes de traducción rotos devuelven un trozo repetido cientos de veces.
/// Esto lo detecta para no mandar basura a la voz.
pub fn looks_degenerate(input: &str, output: &str) -> bool {
    let out: Vec<char> = output.chars().collect();
    if out.len() > input.chars().count() * 4 + 80 {
        return true;
    }
    for len in 3..=14 {
        if out.len() < len * 6 {
            break;
        }
        let mut i = 0;
        while i + len * 6 <= out.len() {
            let pat = &out[i..i + len];
            let mut reps = 1;
            let mut j = i + len;
            while j + len <= out.len() && &out[j..j + len] == pat {
                reps += 1;
                j += len;
            }
            if reps >= 6 && pat.iter().any(|c| c.is_alphabetic()) {
                return true;
            }
            i += 1;
        }
    }
    false
}

/// Whisper a veces «alucina» frases típicas con silencio o ruido.
pub fn is_hallucination(text: &str) -> bool {
    let t = text.trim().trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    if t.is_empty() {
        return true;
    }
    // Solo frases que casi nunca se dicen de verdad en una llamada («thank you» sí se dice).
    const KNOWN: &[&str] = &[
        "thanks for watching",
        "thank you for watching",
        "you",
        "subtítulos realizados por la comunidad de amara.org",
        "gracias por ver el video",
    ];
    KNOWN.contains(&t.as_str())
}

/// Deduce si un texto está en inglés o en español («en», «es», o «» si no se sabe).
pub fn guess_lang(text: &str) -> String {
    const ES: &[&str] = &[
        "que", "de", "el", "la", "los", "las", "es", "y", "en", "un", "una", "por", "con", "para", "no",
        "se", "lo", "está", "pero", "como", "más", "sí", "hola", "gracias", "bueno", "vale", "muy", "yo",
        "tú", "mi", "te", "me", "del", "al", "hay", "eso", "esto", "también", "ya", "puedes", "tengo",
    ];
    const EN: &[&str] = &[
        "the", "and", "is", "you", "to", "of", "that", "it", "we", "i", "a", "in", "for", "are", "this",
        "be", "have", "do", "not", "with", "on", "can", "what", "so", "yes", "hi", "hello", "thanks",
        "okay", "my", "your", "will", "would", "there", "they", "just", "about", "let's", "i'm", "it's",
    ];
    let lower = text.to_lowercase();
    let mut es = lower.chars().filter(|c| "ñáéíóú¿¡".contains(*c)).count() as i32 * 2;
    let mut en = 0;
    for w in lower.split(|c: char| !(c.is_alphabetic() || c == '\'')) {
        if w.is_empty() {
            continue;
        }
        if ES.contains(&w) {
            es += 1;
        }
        if EN.contains(&w) {
            en += 1;
        }
    }
    match es.cmp(&en) {
        _ if es + en == 0 => String::new(),
        std::cmp::Ordering::Greater => "es".into(),
        std::cmp::Ordering::Less => "en".into(),
        std::cmp::Ordering::Equal => String::new(),
    }
}

/// Parte un texto en frases (por «.», «?», «!», «…» seguidos de espacio). Las frases muy cortas
/// se juntan con la siguiente para no perder contexto.
pub fn split_sentences(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut cur = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        cur.push(c);
        let end = matches!(c, '.' | '?' | '!' | '…') && chars.get(i + 1).map(|n| n.is_whitespace()).unwrap_or(true);
        if end && cur.trim().chars().count() >= 12 {
            out.push(cur.trim().to_string());
            cur.clear();
        }
    }
    if !cur.trim().is_empty() {
        match out.last_mut() {
            Some(last) if cur.trim().chars().count() < 12 => {
                last.push(' ');
                last.push_str(cur.trim());
            }
            _ => out.push(cur.trim().to_string()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn langs() {
        assert_eq!(normalize_lang("English"), "en");
        assert_eq!(normalize_lang("es-MX"), "es");
        assert_eq!(normalize_lang("EN"), "en");
    }

    #[test]
    fn degenerate() {
        let bad = "mainstre".repeat(40);
        assert!(looks_degenerate("Hola. Sí, te escucho bien.", &bad));
        assert!(!looks_degenerate("Hello, can you hear me?", "Hola, ¿me escuchas?"));
        assert!(!looks_degenerate("No, no, no.", "No, no, no."));
    }

    #[test]
    fn guesses_language() {
        assert_eq!(guess_lang("Hola, sí, te escucho bien. Empecemos con la reunión de hoy."), "es");
        assert_eq!(guess_lang("Can you send me the report by Friday?"), "en");
        assert_eq!(guess_lang("Okay"), "en");
        assert_eq!(guess_lang("Mmm"), "");
    }

    #[test]
    fn splits_sentences() {
        assert_eq!(
            split_sentences("Hola, sí, te escucho bien. Empecemos con la reunión de hoy. Ok."),
            ["Hola, sí, te escucho bien.", "Empecemos con la reunión de hoy. Ok."]
        );
        assert_eq!(split_sentences("¿Sí? Claro que sí, lo envío el lunes."), ["¿Sí? Claro que sí, lo envío el lunes."]);
        assert_eq!(split_sentences("Son 3.5 millones"), ["Son 3.5 millones"]);
    }
}
