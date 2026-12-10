//! Emotes de 7TV, BetterTTV y FrankerFaceZ: los que ven en el chat de Twitch
//! quienes usan esas extensiones. Son APIs públicas, sin cuenta.

use super::http;
use anyhow::{Result, bail};
use serde::Deserialize;
use std::collections::HashMap;

/// Lee los emotes de un servicio para un canal: (nombre, URL).
type Fetch = fn(&str) -> Result<Vec<(String, String)>>;

/// Nombre del emote → URL de su imagen. Los del canal sustituyen a los globales
/// y, con el mismo nombre, manda 7TV sobre BetterTTV y éste sobre FrankerFaceZ.
pub fn emotes(twitch_user_id: &str) -> HashMap<String, String> {
    let sources: [(&str, Fetch); 6] = [
        ("FFZ global", |_| ffz("https://api.betterttv.net/3/cached/frankerfacez/emotes/global")),
        ("BTTV global", |_| bttv_list("https://api.betterttv.net/3/cached/emotes/global")),
        ("7TV global", |_| seventv_set("https://7tv.io/v3/emote-sets/global")),
        ("FFZ", |id| ffz(&format!("https://api.betterttv.net/3/cached/frankerfacez/users/twitch/{}", http::encode(id)))),
        ("BTTV", bttv_channel),
        ("7TV", seventv_user),
    ];
    let mut out = HashMap::new();
    for (what, fetch) in sources {
        match fetch(twitch_user_id) {
            Ok(list) => out.extend(list),
            Err(e) => log::info!("Emotes de {what}: {e:#}"),
        }
    }
    out
}

/// El cuerpo JSON de `url`; `None` si el canal no tiene cuenta en ese servicio (404).
fn get<T: serde::de::DeserializeOwned>(url: &str) -> Result<Option<T>> {
    let resp = http::request("GET", url, &[], http::Body::None)?;
    match resp.status {
        404 => Ok(None),
        _ if resp.ok() => Ok(Some(resp.json()?)),
        status => bail!("HTTP {status}"),
    }
}

#[derive(Deserialize)]
struct Bttv {
    id: String,
    code: String,
}

fn bttv_url(emotes: Vec<Bttv>) -> impl Iterator<Item = (String, String)> {
    emotes.into_iter().map(|e| (e.code, format!("https://cdn.betterttv.net/emote/{}/2x", e.id)))
}

fn bttv_list(url: &str) -> Result<Vec<(String, String)>> {
    Ok(get::<Vec<Bttv>>(url)?.map(|list| bttv_url(list).collect()).unwrap_or_default())
}

fn bttv_channel(id: &str) -> Result<Vec<(String, String)>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct User {
        #[serde(default)]
        channel_emotes: Vec<Bttv>,
        #[serde(default)]
        shared_emotes: Vec<Bttv>,
    }
    let url = format!("https://api.betterttv.net/3/cached/users/twitch/{}", http::encode(id));
    Ok(get::<User>(&url)?
        .map(|user| bttv_url(user.shared_emotes).chain(bttv_url(user.channel_emotes)).collect())
        .unwrap_or_default())
}

/// FrankerFaceZ, tal como lo sirve BetterTTV (mismo formato para globales y canal).
fn ffz(url: &str) -> Result<Vec<(String, String)>> {
    #[derive(Deserialize)]
    struct Emote {
        code: String,
        images: HashMap<String, Option<String>>,
    }
    let list = get::<Vec<Emote>>(url)?.unwrap_or_default();
    Ok(list
        .into_iter()
        .filter_map(|e| {
            let url = ["2x", "1x", "4x"].iter().find_map(|size| e.images.get(*size).cloned().flatten())?;
            Some((e.code, url))
        })
        .collect())
}

#[derive(Deserialize)]
struct SevenTvSet {
    #[serde(default)]
    emotes: Vec<SevenTvEmote>,
}

#[derive(Deserialize)]
struct SevenTvEmote {
    name: String,
    data: SevenTvData,
}

#[derive(Deserialize)]
struct SevenTvData {
    host: SevenTvHost,
}

#[derive(Deserialize)]
struct SevenTvHost {
    url: String,
    files: Vec<SevenTvFile>,
}

#[derive(Deserialize)]
struct SevenTvFile {
    name: String,
}

/// Archivos preferidos: un tamaño que se lee bien y un formato que todos decodifican.
const SEVENTV_FILES: [&str; 6] = ["2x.png", "2x.gif", "2x.webp", "1x.png", "1x.gif", "1x.webp"];

fn seventv_emotes(set: SevenTvSet) -> Vec<(String, String)> {
    set.emotes
        .into_iter()
        .filter_map(|e| {
            let host = e.data.host;
            let file = SEVENTV_FILES.iter().find(|name| host.files.iter().any(|f| f.name == **name))?;
            let base = host.url.trim_end_matches('/');
            let base = if base.starts_with("//") { format!("https:{base}") } else { base.to_string() };
            Some((e.name, format!("{base}/{file}")))
        })
        .collect()
}

fn seventv_set(url: &str) -> Result<Vec<(String, String)>> {
    Ok(get::<SevenTvSet>(url)?.map(seventv_emotes).unwrap_or_default())
}

fn seventv_user(id: &str) -> Result<Vec<(String, String)>> {
    #[derive(Deserialize)]
    struct User {
        emote_set: Option<SevenTvSet>,
    }
    let url = format!("https://7tv.io/v3/users/twitch/{}", http::encode(id));
    Ok(get::<User>(&url)?.and_then(|u| u.emote_set).map(seventv_emotes).unwrap_or_default())
}

/// Añade a `emotes` (intervalos en bytes de `text`, ordenados) los de `extra`
/// en las palabras que no tienen ya uno. Devuelve la lista ordenada.
pub fn merge<T>(
    text: &str,
    mut emotes: Vec<(std::ops::Range<usize>, T)>,
    extra: impl Fn(&str) -> Option<T>,
) -> Vec<(std::ops::Range<usize>, T)> {
    let mut added = Vec::new();
    for word in text.split_whitespace() {
        let start = word.as_ptr() as usize - text.as_ptr() as usize;
        let range = start..start + word.len();
        if emotes.iter().any(|(r, _)| r.start < range.end && range.start < r.end) {
            continue;
        }
        if let Some(value) = extra(word) {
            added.push((range, value));
        }
    }
    if !added.is_empty() {
        emotes.extend(added);
        emotes.sort_by_key(|(r, _)| r.start);
    }
    emotes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_each_service() {
        let set: SevenTvSet = serde_json::from_str(
            r#"{"emotes":[{"name":"catJAM","data":{"host":{"url":"//cdn.7tv.app/emote/abc","files":[{"name":"1x.webp"},{"name":"2x.webp"},{"name":"2x.avif"}]}}},
                           {"name":"raro","data":{"host":{"url":"//cdn.7tv.app/emote/x","files":[{"name":"2x.avif"}]}}}]}"#,
        )
        .unwrap();
        assert_eq!(seventv_emotes(set), vec![("catJAM".to_string(), "https://cdn.7tv.app/emote/abc/2x.webp".to_string())]);
        let bttv: Vec<Bttv> = serde_json::from_str(r#"[{"id":"54fa","code":"KEKW","imageType":"png"}]"#).unwrap();
        assert_eq!(bttv_url(bttv).collect::<Vec<_>>(), vec![("KEKW".into(), "https://cdn.betterttv.net/emote/54fa/2x".into())]);
    }

    #[test]
    fn merges_only_free_words() {
        let text = "Kappa catJAM hola catJAM";
        let native = vec![(0..5, "twitch")];
        let merged = merge(text, native, |w| (w == "catJAM" || w == "Kappa").then_some("7tv"));
        assert_eq!(merged, vec![(0..5, "twitch"), (6..12, "7tv"), (18..24, "7tv")]);
    }
}
