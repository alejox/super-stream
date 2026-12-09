//! Flujos H.264 en formato Annex B (prefijos de inicio `00 00 01`), que es lo
//! que entregan los codificadores de Media Foundation, convertidos a lo que
//! piden FLV/RTMP y MP4: NALUs con prefijo de longitud (AVCC) y el registro
//! `AVCDecoderConfigurationRecord` (`avcC`) con SPS y PPS.

/// Tipos de NALU que importan aquí.
pub const NAL_SPS: u8 = 7;
pub const NAL_PPS: u8 = 8;
const NAL_AUD: u8 = 9;
const NAL_SEI: u8 = 6;

/// Un acceso (frame) ya separado en NALUs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccessUnit {
    /// NALUs de imagen (slices y SEI), en orden y sin prefijos.
    pub slices: Vec<Vec<u8>>,
    pub sps: Option<Vec<u8>>,
    pub pps: Option<Vec<u8>>,
}

/// Separa un flujo Annex B en NALUs (sin los prefijos de inicio). Admite
/// prefijos de 3 y de 4 bytes y bytes de relleno a cero al final de cada NALU.
pub fn split_annex_b(data: &[u8]) -> Vec<&[u8]> {
    let mut nalus = Vec::new();
    let mut i = 0;
    let mut start = None;
    while i + 2 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            if let Some(s) = start {
                nalus.push(trim_zeros(&data[s..i]));
            }
            i += 3;
            start = Some(i);
        } else {
            i += 1;
        }
    }
    if let Some(s) = start {
        nalus.push(trim_zeros(&data[s..]));
    }
    nalus.retain(|n| !n.is_empty());
    nalus
}

fn trim_zeros(nalu: &[u8]) -> &[u8] {
    let end = nalu.iter().rposition(|&b| b != 0).map_or(0, |p| p + 1);
    &nalu[..end]
}

/// Clasifica las NALUs de un frame: separa SPS y PPS (para `avcC`) de los
/// slices, y descarta los delimitadores de acceso (AUD), que FLV no lleva.
pub fn parse_access_unit(annex_b: &[u8]) -> AccessUnit {
    let mut unit = AccessUnit::default();
    for nalu in split_annex_b(annex_b) {
        match nalu[0] & 0x1F {
            NAL_SPS => unit.sps = Some(nalu.to_vec()),
            NAL_PPS => unit.pps = Some(nalu.to_vec()),
            NAL_AUD => {}
            _ => unit.slices.push(nalu.to_vec()),
        }
    }
    unit
}

/// Tamaño en bytes de los slices en AVCC (prefijo de longitud de 4 bytes cada uno).
pub fn avcc_len(unit: &AccessUnit) -> usize {
    unit.slices.iter().map(|s| s.len() + 4).sum()
}

/// Escribe los slices en formato AVCC al final de `out`.
pub fn write_avcc(unit: &AccessUnit, out: &mut Vec<u8>) {
    for slice in &unit.slices {
        out.extend_from_slice(&(slice.len() as u32).to_be_bytes());
        out.extend_from_slice(slice);
    }
}

/// `AVCDecoderConfigurationRecord` para un SPS y un PPS.
pub fn decoder_configuration(sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let mut avcc = Vec::with_capacity(11 + sps.len() + pps.len());
    avcc.push(1); // configurationVersion
    avcc.extend_from_slice(&sps[1..4.min(sps.len())]); // profile_idc, constraint flags, level_idc
    while avcc.len() < 4 {
        avcc.push(0);
    }
    avcc.push(0xFF); // lengthSizeMinusOne = 3 (prefijos de 4 bytes)
    avcc.push(0xE1); // un SPS
    avcc.extend_from_slice(&(sps.len() as u16).to_be_bytes());
    avcc.extend_from_slice(sps);
    avcc.push(1); // un PPS
    avcc.extend_from_slice(&(pps.len() as u16).to_be_bytes());
    avcc.extend_from_slice(pps);
    avcc
}

/// Quita los SEI (metadatos del codificador, que algunos servidores rechazan en
/// cantidad) sin tocar los slices.
pub fn strip_sei(unit: &mut AccessUnit) {
    unit.slices.retain(|s| s[0] & 0x1F != NAL_SEI);
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPS: [u8; 8] = [0x67, 0x64, 0x00, 0x1F, 0xAC, 0xD9, 0x40, 0x50];
    const PPS: [u8; 4] = [0x68, 0xEB, 0xE3, 0xCB];

    fn stream() -> Vec<u8> {
        let mut s = vec![0, 0, 0, 1, 0x09, 0xF0]; // AUD
        s.extend_from_slice(&[0, 0, 0, 1]);
        s.extend_from_slice(&SPS);
        s.extend_from_slice(&[0, 0, 1]);
        s.extend_from_slice(&PPS);
        s.extend_from_slice(&[0, 0, 0, 1, 0x65, 0x88, 0x84, 0x00, 0x00]); // IDR con relleno
        s
    }

    #[test]
    fn splits_three_and_four_byte_prefixes() {
        let data = stream();
        let nalus = split_annex_b(&data);
        assert_eq!(nalus.len(), 4);
        assert_eq!(nalus[1], &SPS);
        assert_eq!(nalus[2], &PPS);
        assert_eq!(nalus[3], &[0x65, 0x88, 0x84]);
    }

    #[test]
    fn access_unit_separates_parameter_sets_and_drops_aud() {
        let unit = parse_access_unit(&stream());
        assert_eq!(unit.sps.as_deref(), Some(&SPS[..]));
        assert_eq!(unit.pps.as_deref(), Some(&PPS[..]));
        assert_eq!(unit.slices, vec![vec![0x65, 0x88, 0x84]]);
        let mut out = Vec::new();
        write_avcc(&unit, &mut out);
        assert_eq!(out, [0, 0, 0, 3, 0x65, 0x88, 0x84]);
        assert_eq!(avcc_len(&unit), out.len());
    }

    #[test]
    fn avcc_record_layout() {
        let rec = decoder_configuration(&SPS, &PPS);
        assert_eq!(&rec[..6], &[1, 0x64, 0x00, 0x1F, 0xFF, 0xE1]);
        assert_eq!(u16::from_be_bytes([rec[6], rec[7]]) as usize, SPS.len());
        assert_eq!(&rec[8..16], &SPS);
        assert_eq!(rec[16], 1);
        assert_eq!(u16::from_be_bytes([rec[17], rec[18]]) as usize, PPS.len());
        assert_eq!(&rec[19..], &PPS);
    }

    #[test]
    fn strip_sei_keeps_slices() {
        let mut unit = AccessUnit { slices: vec![vec![0x06, 1], vec![0x41, 2]], ..Default::default() };
        strip_sei(&mut unit);
        assert_eq!(unit.slices, vec![vec![0x41, 2]]);
    }
}
