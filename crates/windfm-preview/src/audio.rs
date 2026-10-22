//! 音频：时长、码率、采样率与标签（标题 / 艺术家 / 专辑…），连同封面一起交出。
//!
//! 只读信息，不管播放——播放要的是一个真实存在的文件和一个系统级的播放器，
//! 那是 UI 侧（`windfm-audio`）的事。这里给出的 [`PreviewData::Audio`] 带着路径，
//! 宿主据此决定能不能放。

use std::io::Cursor;
use std::time::Duration;

use lofty::prelude::*;
use lofty::probe::Probe;

use crate::{ImageBytes, PreviewData, Provider, Source};

/// 压缩包里的音频读多少字节去解析（磁盘上的文件不受此限，见 `preview`）。只读头部的话
/// 时长与码率可能不准（MP4 的 moov 常在末尾，VBR MP3 要数帧），信息行会标明；
/// 换来的是在包里按方向键扫过时，每停一下不必现解几十 MB。
pub const ARCHIVE_LIMIT: usize = 8 * 1024 * 1024;

const EXTS: &[&str] = &[
    "mp3", "flac", "wav", "ogg", "oga", "opus", "m4a", "m4b", "aac", "wma", "aiff", "aif", "ape",
    "wv", "mpc",
];

/// 扩展名看着是音频。UI 侧也用它决定要不要给播放控件。
pub fn is_audio_ext(ext: &str) -> bool {
    EXTS.contains(&ext.to_ascii_lowercase().as_str())
}

pub struct AudioProvider;

impl Provider for AudioProvider {
    fn id(&self) -> &'static str {
        "audio"
    }

    fn can_handle(&self, src: &Source) -> bool {
        !src.is_dir && is_audio_ext(&src.ext())
    }

    fn preview(&self, src: &Source) -> Option<PreviewData> {
        // 磁盘上的文件直接交给 lofty：它要 Read + Seek，只读标签与需要的那几段，
        // 一首几百 MB 的无损也只碰几 KB。这是对"provider 只经回调取字节"的一处例外——
        // 回调只给得出一段头部，而按方向键扫一目录的音乐时，每停一下都整段读进内存
        // 太重了。压缩包里的条目没有可 seek 的文件，才退回读头部。
        let (file, truncated) = if src.in_archive {
            let (data, truncated) = (src.read_head)(ARCHIVE_LIMIT).ok()?;
            let probe = Probe::new(Cursor::new(data)).guess_file_type().ok()?;
            (probe.read().ok()?, truncated)
        } else {
            let f = std::fs::File::open(src.path).ok()?;
            let probe = Probe::new(std::io::BufReader::new(f))
                .guess_file_type()
                .ok()?;
            (probe.read().ok()?, false)
        };
        // 解析失败（扩展名是 mp3、内容不是）就让给后面的十六进制
        let props = file.properties();

        let mut info = vec![format_name(file.file_type())];
        let dur = props.duration();
        if !dur.is_zero() {
            info.push(format_duration(dur));
        }
        if let Some(k) = props.audio_bitrate().or(props.overall_bitrate()) {
            info.push(format!("{k} kbps"));
        }
        if let Some(hz) = props.sample_rate() {
            info.push(format!("{:.1} kHz", hz as f32 / 1000.0));
        }
        if let Some(bits) = props.bit_depth() {
            info.push(format!("{bits} bit"));
        }
        if let Some(ch) = props.channels() {
            info.push(match ch {
                1 => "单声道".into(),
                2 => "立体声".into(),
                n => format!("{n} 声道"),
            });
        }
        info.push(windfm_core::format::human_size(src.size));
        if truncated {
            info.push("只解析了前 8 MB，时长可能不准".into());
        }

        let mut fields = Vec::new();
        let mut cover = None;
        if let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) {
            let mut put = |k: &str, v: Option<String>| {
                // 老 MP3 的标签常把 GBK 字节写进标成 Latin-1 的帧（ID3v1 则根本不标编码），
                // 照读就是一串 ÍõóÝ：按系统代码页还原
                let v = v.map(|v| windfm_core::text_enc::fix_latin1_mojibake(&v).unwrap_or(v));
                if let Some(v) = v.filter(|v| !v.trim().is_empty()) {
                    fields.push((k.to_string(), v));
                }
            };
            put("标题", tag.title().map(|s| s.into_owned()));
            put("艺术家", tag.artist().map(|s| s.into_owned()));
            put("专辑", tag.album().map(|s| s.into_owned()));
            put("年份", tag.date().map(|d| d.year.to_string()));
            put(
                "音轨",
                tag.track().map(|t| match tag.track_total() {
                    Some(n) => format!("{t} / {n}"),
                    None => t.to_string(),
                }),
            );
            put("流派", tag.genre().map(|s| s.into_owned()));
            put("备注", tag.comment().map(|s| s.into_owned()));
            cover = tag
                .pictures()
                .first()
                .map(|p| ImageBytes(p.data().to_vec()));
        }

        Some(PreviewData::Audio {
            title: src.name.to_string(),
            info: info.join(" · "),
            fields,
            cover,
            duration: (!dur.is_zero()).then_some(dur),
        })
    }
}

/// 格式的通行叫法。lofty 的枚举名按容器取（mp3 叫 `Mpeg`、m4a 叫 `Mp4`），照搬给人看会懵。
fn format_name(t: lofty::file::FileType) -> String {
    use lofty::file::FileType as T;
    match t {
        T::Mpeg => "MP3".into(),
        T::Mp4 => "MP4 音频".into(),
        T::Aac => "AAC".into(),
        T::Flac => "FLAC".into(),
        T::Wav => "WAV".into(),
        T::Aiff => "AIFF".into(),
        T::Vorbis => "Ogg Vorbis".into(),
        T::Opus => "Opus".into(),
        T::Speex => "Speex".into(),
        T::Ape => "APE".into(),
        T::WavPack => "WavPack".into(),
        T::Mpc => "Musepack".into(),
        other => format!("{other:?}"),
    }
}

/// `3:07`、`1:02:03`。
pub fn format_duration(d: Duration) -> String {
    let s = d.as_secs();
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Fake;

    /// 最小的 PCM WAV：44.1 kHz 16 bit 立体声，`secs` 秒静音。
    fn wav(secs: u32) -> Vec<u8> {
        let rate = 44_100u32;
        let data_len = rate * 4 * secs;
        let mut v = Vec::new();
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&(36 + data_len).to_le_bytes());
        v.extend_from_slice(b"WAVEfmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes()); // PCM
        v.extend_from_slice(&2u16.to_le_bytes()); // 声道
        v.extend_from_slice(&rate.to_le_bytes());
        v.extend_from_slice(&(rate * 4).to_le_bytes());
        v.extend_from_slice(&4u16.to_le_bytes());
        v.extend_from_slice(&16u16.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&data_len.to_le_bytes());
        v.resize(v.len() + data_len as usize, 0);
        v
    }

    #[test]
    fn wav的时长采样率声道都进信息行() {
        // 压缩包里的条目：走读头部那条路
        let mut f = Fake::file("a.wav", &wav(2));
        f.in_archive = true;
        let data = f.with(|s| AudioProvider.preview(s)).unwrap();
        let PreviewData::Audio { info, duration, .. } = data else {
            panic!("应当是音频");
        };
        assert_eq!(duration, Some(Duration::from_secs(2)));
        assert!(info.starts_with("WAV · 0:02"), "{info}");
        assert!(
            info.contains("44.1 kHz") && info.contains("立体声"),
            "{info}"
        );
    }

    #[test]
    fn 磁盘上的文件直接按路径解析() {
        let p = std::env::temp_dir().join(format!("windfm-audio-{}.wav", std::process::id()));
        std::fs::write(&p, wav(3)).unwrap();
        // 字节给空的：证明没走读头部，而是自己开的文件
        let f = Fake::file(p.to_str().unwrap(), b"");
        let data = f.with(|s| AudioProvider.preview(s));
        let _ = std::fs::remove_file(&p);
        let Some(PreviewData::Audio { duration, .. }) = data else {
            panic!("应当是音频：{data:?}");
        };
        assert_eq!(duration, Some(Duration::from_secs(3)));
    }

    #[test]
    fn 扩展名是音频但内容不是_让给后面的预览() {
        let mut f = Fake::file("fake.mp3", b"definitely not audio");
        f.in_archive = true;
        assert!(f.with(|s| AudioProvider.preview(s)).is_none());
        // 磁盘上不存在的文件也一样让出去，不 panic
        assert!(Fake::file("no-such.mp3", b"")
            .with(|s| AudioProvider.preview(s))
            .is_none());
    }

    #[test]
    fn 时长格式() {
        assert_eq!(format_duration(Duration::from_secs(187)), "3:07");
        assert_eq!(format_duration(Duration::from_secs(3723)), "1:02:03");
        assert_eq!(format_duration(Duration::ZERO), "0:00");
    }
}
