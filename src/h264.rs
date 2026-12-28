//! H.264 and AAC as RTMP carries them, which is as FLV files hold them; and the picture format
//! encoders take.

/// Kinds of units in an H.264 stream.
const WHOLE_PICTURE: u8 = 5;
const SEQUENCE: u8 = 7;
const PICTURE: u8 = 8;
const DELIMITER: u8 = 9;

/// What FLV puts before a picture and before a header. The rest is what MP4 holds too.
pub const PREFIX: usize = 5;

/// Turns an RGBA picture `width` wide into NV12: brightness for each pixel, then colour for each
/// square of four. BT.709, as HD video.
pub fn to_nv12(rgba: &[u8], width: usize, nv12: &mut [u8]) {
    let height = rgba.len() / 4 / width;
    let (luma, chroma) = nv12.split_at_mut(width * height);
    let rows = rgba.chunks_exact(width * 4);
    for (row, out) in rows.zip(luma.chunks_exact_mut(width)) {
        for (px, y) in row.as_chunks::<4>().0.iter().zip(out) {
            let [r, g, b, _] = px.map(i32::from);
            *y = ((47 * r + 157 * g + 16 * b + 4224) >> 8) as u8;
        }
    }
    let pairs = rgba.chunks_exact(width * 8);
    for (rows, out) in pairs.zip(chroma.chunks_exact_mut(width)) {
        let (top, bottom) = rows.split_at(width * 4);
        let squares = top.as_chunks::<8>().0.iter().zip(bottom.as_chunks::<8>().0);
        for ((t, l), uv) in squares.zip(out.as_chunks_mut::<2>().0) {
            let sum = |c: usize| {
                i32::from(t[c]) + i32::from(t[c + 4]) + i32::from(l[c]) + i32::from(l[c + 4])
            };
            let (r, g, b) = (sum(0), sum(1), sum(2));
            // Sums of four: two more bits to drop.
            uv[0] = ((-26 * r - 86 * g + 112 * b + 131_584) >> 10) as u8;
            uv[1] = ((112 * r - 102 * g - 10 * b + 131_584) >> 10) as u8;
        }
    }
}

/// The units of a stream where a start code (0 0 1) precedes each.
fn units(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        match data[i + 2] {
            1 if data[i] == 0 && data[i + 1] == 0 => {
                starts.push(i);
                i += 3;
            }
            0 => i += 1,
            // Whatever is here is not in a start code.
            _ => i += 3,
        }
    }
    let ends = starts.iter().skip(1).copied().chain([data.len()]);
    starts
        .iter()
        .zip(ends)
        .map(|(start, end)| {
            let unit = &data[start + 3..end];
            // Start codes may have a longer run of zeros, no unit ends with one.
            let len = unit.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
            &unit[..len]
        })
        .filter(|u| !u.is_empty())
        .collect()
}

/// A picture ready to be sent.
#[derive(Debug, PartialEq)]
pub struct Picture {
    /// Decoders can start here.
    pub key: bool,
    /// What decoders need first, when the picture came with it.
    pub header: Option<Vec<u8>>,
    pub data: Vec<u8>,
}

/// Lays out what an encoder gives for one picture; nothing if it holds no picture.
pub fn picture(encoded: &[u8]) -> Option<Picture> {
    let units = units(encoded);
    let kind = |u: &&[u8]| u[0] & 0x1F;
    let find = |wanted| units.iter().find(|u| kind(u) == wanted);
    let key = find(WHOLE_PICTURE).is_some();
    let header = match (find(SEQUENCE), find(PICTURE)) {
        (Some(sequence), Some(picture)) if sequence.len() > 3 => Some(header(sequence, picture)),
        _ => None,
    };
    // Frame type, codec, "a picture", and no delay before it is shown.
    let mut data = vec![if key { 0x17 } else { 0x27 }, 1, 0, 0, 0];
    let before = data.len();
    for unit in &units {
        if ![SEQUENCE, PICTURE, DELIMITER].contains(&kind(unit)) {
            data.extend((unit.len() as u32).to_be_bytes());
            data.extend(*unit);
        }
    }
    (data.len() > before).then_some(Picture { key, header, data })
}

fn header(sequence: &[u8], picture: &[u8]) -> Vec<u8> {
    let mut out = vec![0x17, 0, 0, 0, 0];
    // Version, profile, constraints and level, then lengths on 4 bytes.
    out.extend([1, sequence[1], sequence[2], sequence[3], 0xFF]);
    for (count, unit) in [(0xE1, sequence), (1, picture)] {
        out.push(count);
        out.extend((unit.len() as u16).to_be_bytes());
        out.extend(unit);
    }
    out
}

/// A piece of AAC sound ready to be sent.
pub fn sound(encoded: &[u8]) -> Vec<u8> {
    [&[0xAF, 1], encoded].concat()
}

/// What decoders need before the first piece of sound.
pub fn sound_header(config: &[u8]) -> Vec<u8> {
    [&[0xAF, 0], config].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_become_nv12() {
        let nv12 = |px: [u8; 4]| {
            let mut out = [0; 6];
            to_nv12(&px.repeat(4), 2, &mut out);
            assert!(out[..4].iter().all(|y| *y == out[0]));
            [out[0], out[4], out[5]]
        };
        // Reference values of BT.709 in the 16-235 range, give or take one.
        for (px, expected) in [
            ([0, 0, 0, 255], [16, 128, 128]),
            ([255, 255, 255, 255], [235, 128, 128]),
            ([255, 0, 0, 255], [63, 102, 240]),
            ([0, 255, 0, 255], [173, 42, 26]),
            ([0, 0, 255, 255], [32, 240, 118]),
        ] {
            let got = nv12(px);
            let close = got.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1);
            assert!(close, "{px:?}: {got:?} instead of {expected:?}");
        }
    }

    #[test]
    fn units_are_told_apart() {
        let data = [0, 0, 0, 1, 7, 9, 0, 0, 1, 8, 0, 0, 3, 5, 0, 0, 0, 1, 5];
        assert_eq!(units(&data), [&[7, 9][..], &[8, 0, 0, 3, 5], &[5]]);
        assert!(units(&[1, 2]).is_empty());
    }

    #[test]
    fn a_whole_picture_brings_its_header() {
        let data = [
            0, 0, 0, 1, 0x67, 100, 0, 31, 0, 0, 0, 1, 0x68, 2, 0, 0, 1, 0x65, 9,
        ];
        let p = picture(&data).unwrap();
        assert!(p.key);
        assert_eq!(p.data, [0x17, 1, 0, 0, 0, 0, 0, 0, 2, 0x65, 9]);
        let header = p.header.unwrap();
        assert_eq!(header[5..11], [1, 100, 0, 31, 0xFF, 0xE1]);
        assert_eq!(header[11..], [0, 4, 0x67, 100, 0, 31, 1, 0, 2, 0x68, 2]);
    }

    #[test]
    fn a_partial_picture_has_none() {
        let p = picture(&[0, 0, 1, 0x41, 9]).unwrap();
        assert_eq!((p.key, p.header), (false, None));
        assert_eq!(picture(&[0, 0, 1, 9, 16]), None);
    }
}
