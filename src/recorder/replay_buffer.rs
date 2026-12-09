use std::collections::VecDeque;

#[derive(Clone, Debug)]
pub struct EncodedPacket {
    pub is_video: bool,
    pub is_keyframe: bool,
    pub pts_100ns: i64,
    #[allow(dead_code)] // MP4 へ書くときの並び確認用（今は pts だけで足りている）
    pub dts_100ns: i64,
    pub duration_100ns: i64,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct ReplayStats {
    pub buffered_secs: f32,
    pub memory_bytes: usize,
    #[allow(dead_code)] // 診断で見る用
    pub packet_count: usize,
}

#[derive(Clone, Debug)]
pub struct ReplaySnapshot {
    pub packets: Vec<EncodedPacket>,
    pub base_pts_100ns: i64,
    pub duration_secs: f32,
}

pub struct ReplayBuffer {
    packets: VecDeque<EncodedPacket>,
    total_bytes: usize,
    max_duration_100ns: i64,
    max_bytes: usize,
}

impl ReplayBuffer {
    pub fn new(duration_secs: u32, max_memory_mb: u32) -> Self {
        let secs = duration_secs.clamp(10, 300) as i64;
        let bytes = (max_memory_mb.clamp(64, 1024) as usize) * 1024 * 1024;
        ReplayBuffer {
            packets: VecDeque::with_capacity(2048),
            total_bytes: 0,
            max_duration_100ns: secs * 10_000_000,
            max_bytes: bytes,
        }
    }

    pub fn clear(&mut self) {
        self.packets.clear();
        self.total_bytes = 0;
    }

    pub fn push(&mut self, pkt: EncodedPacket) {
        let is_kf = pkt.is_video && pkt.is_keyframe;
        self.total_bytes += pkt.data.len();
        self.packets.push_back(pkt);
        if is_kf || self.total_bytes > self.max_bytes {
            self.prune();
        }
    }

    fn latest_video_pts(&self) -> Option<i64> {
        self.packets.iter().rev().find(|p| p.is_video).map(|p| p.pts_100ns)
    }

    fn earliest_video_pts(&self) -> Option<i64> {
        self.packets.iter().find(|p| p.is_video).map(|p| p.pts_100ns)
    }

    /// 古い GOP 単位で先頭から破棄し、「先頭映像パケットは必ずキーフレーム」の不変条件を維持する
    fn prune(&mut self) {
        // 先頭が非キーフレームの映像パケットや、最初の映像より古い孤立パケットを除去
        while let Some(front) = self.packets.front() {
            if front.is_video && front.is_keyframe {
                break;
            }
            if !front.is_video {
                if let Some(first_vid_kf) = self.packets.iter().find(|p| p.is_video && p.is_keyframe) {
                    if front.pts_100ns >= first_vid_kf.pts_100ns {
                        break;
                    }
                } else {
                    // 映像キーフレームがまだ 1 つもない場合はサイズ超過時のみ音声を落とす
                    if self.total_bytes <= self.max_bytes {
                        break;
                    }
                }
            }
            if let Some(p) = self.packets.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(p.data.len());
            }
        }

        // 1) 保持秒数を超えた古い GOP を削除（次のキーフレームの位置を確認しつつ）
        if let Some(latest_pts) = self.latest_video_pts() {
            let keep_margin = 20_000_000; // 2秒GOPの切り出し余裕
            loop {
                let mut kf_indices = self
                    .packets
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.is_video && p.is_keyframe)
                    .map(|(i, p)| (i, p.pts_100ns));
                let Some((_first_i, first_pts)) = kf_indices.next() else {
                    break;
                };
                let Some((second_i, second_pts)) = kf_indices.next() else {
                    break;
                };
                if latest_pts - second_pts >= self.max_duration_100ns + keep_margin
                    && latest_pts - first_pts > self.max_duration_100ns + keep_margin
                {
                    self.drop_before_index(second_i, second_pts);
                } else {
                    break;
                }
            }
        }

        // 2) RAM 上限超過時は最古の GOP 単位で破棄
        while self.total_bytes > self.max_bytes {
            let mut kf_indices = self
                .packets
                .iter()
                .enumerate()
                .filter(|(_, p)| p.is_video && p.is_keyframe)
                .map(|(i, p)| (i, p.pts_100ns));
            let _ = kf_indices.next();
            if let Some((second_i, second_pts)) = kf_indices.next() {
                self.drop_before_index(second_i, second_pts);
            } else {
                // 単一 GOP で上限を超える異常時は全クリアして保護
                self.clear();
                break;
            }
        }
    }

    fn drop_before_index(&mut self, next_kf_idx: usize, next_kf_pts: i64) {
        for _ in 0..next_kf_idx {
            if let Some(p) = self.packets.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(p.data.len());
            }
        }
        // 次のキーフレームより古い PTS の音声パケットが残っていれば掃除
        while let Some(front) = self.packets.front() {
            if !front.is_video && front.pts_100ns < next_kf_pts {
                if let Some(p) = self.packets.pop_front() {
                    self.total_bytes = self.total_bytes.saturating_sub(p.data.len());
                }
            } else {
                break;
            }
        }
    }

    pub fn stats(&self) -> ReplayStats {
        let buffered_secs = match (self.earliest_video_pts(), self.latest_video_pts()) {
            (Some(a), Some(b)) if b >= a => ((b - a) as f64 / 10_000_000.0) as f32,
            _ => 0.0,
        };
        ReplayStats {
            buffered_secs,
            memory_bytes: self.total_bytes,
            packet_count: self.packets.len(),
        }
    }

    /// 直前 target_secs 秒以内（不足時はある分すべて）をキーフレーム先頭・PTS=0基準用に切り出す
    pub fn snapshot_for_save(&self, target_secs: u32) -> Option<ReplaySnapshot> {
        let latest_pts = self.latest_video_pts()?;
        let target_span = (target_secs.clamp(5, 300) as i64) * 10_000_000;
        let desired_start = latest_pts - target_span;

        let mut chosen_kf: Option<(usize, i64)> = None;
        for (i, p) in self.packets.iter().enumerate() {
            if p.is_video && p.is_keyframe {
                if chosen_kf.is_none() {
                    chosen_kf = Some((i, p.pts_100ns));
                }
                if p.pts_100ns <= desired_start {
                    chosen_kf = Some((i, p.pts_100ns));
                } else {
                    break;
                }
            }
        }
        let (_kf_idx, base_pts) = chosen_kf?;
        let mut out = Vec::with_capacity(self.packets.len());
        let mut saw_video_kf = false;
        for p in &self.packets {
            if p.is_video {
                if !saw_video_kf {
                    if p.is_keyframe && p.pts_100ns >= base_pts {
                        saw_video_kf = true;
                        out.push(p.clone());
                    }
                } else {
                    out.push(p.clone());
                }
            } else if p.pts_100ns >= base_pts {
                out.push(p.clone());
            }
        }
        if !saw_video_kf {
            return None;
        }
        let duration_secs = ((latest_pts - base_pts).max(0) as f64 / 10_000_000.0) as f32;
        Some(ReplaySnapshot {
            packets: out,
            base_pts_100ns: base_pts,
            duration_secs,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_vid(pts_sec: f64, kf: bool, bytes: usize) -> EncodedPacket {
        let pts = (pts_sec * 10_000_000.0) as i64;
        EncodedPacket {
            is_video: true,
            is_keyframe: kf,
            pts_100ns: pts,
            dts_100ns: pts,
            duration_100ns: 333_333,
            data: vec![0xAA; bytes],
        }
    }

    fn mk_aud(pts_sec: f64, bytes: usize) -> EncodedPacket {
        let pts = (pts_sec * 10_000_000.0) as i64;
        EncodedPacket {
            is_video: false,
            is_keyframe: true,
            pts_100ns: pts,
            dts_100ns: pts,
            duration_100ns: 213_333,
            data: vec![0x55; bytes],
        }
    }

    #[test]
    fn replay_buffer_rotates_by_gop_and_memory_and_rebases_pts() {
        let mut rb = ReplayBuffer::new(10, 64);
        // 0s..18s まで 2秒ごとの GOP で投入
        for sec in 0..18 {
            rb.push(mk_vid(sec as f64, sec % 2 == 0, 1024));
            rb.push(mk_aud(sec as f64 + 0.01, 256));
        }
        // 先頭は必ずキーフレーム
        let first_vid = rb.packets.iter().find(|p| p.is_video).unwrap();
        assert!(first_vid.is_keyframe);
        let st = rb.stats();
        assert!(st.buffered_secs >= 10.0 && st.buffered_secs <= 15.0);

        let snap = rb.snapshot_for_save(10).expect("snapshot");
        let first_snap_vid = snap.packets.iter().find(|p| p.is_video).unwrap();
        assert!(first_snap_vid.is_keyframe);
        assert_eq!(first_snap_vid.pts_100ns, snap.base_pts_100ns);
        assert!(snap.duration_secs >= 9.0);
        for p in &snap.packets {
            assert!(p.pts_100ns - snap.base_pts_100ns >= 0);
        }

        // RAM 上限テスト（64MB だが update_limits ではなく直接テスト用に小上限で確認）
        rb.max_bytes = 5000;
        rb.push(mk_vid(18.0, true, 1024));
        assert!(rb.stats().memory_bytes <= 5000);
        let first_after = rb.packets.iter().find(|p| p.is_video).unwrap();
        assert!(first_after.is_keyframe);

        rb.clear();
        assert_eq!(rb.stats().packet_count, 0);
        assert!(rb.snapshot_for_save(10).is_none());
    }

    #[test]
    fn replay_buffer_saves_short_duration_without_error() {
        let mut rb = ReplayBuffer::new(30, 64);
        for sec in 0..5 {
            rb.push(mk_vid(sec as f64, sec % 2 == 0, 512));
        }
        let snap = rb.snapshot_for_save(30).expect("short snapshot");
        assert!(snap.duration_secs >= 3.5 && snap.duration_secs <= 4.5);
    }
}
