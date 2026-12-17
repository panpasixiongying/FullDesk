//! 用 FullDesk 的纠错模块复现 README 封面实验。两张展示图都作为只读输入。

use image::{RgbImage, imageops};
use nndesk_domain::FecTierKind;
use nndesk_uu_engine::fec::{AdaptiveFecCodec, FecError};

const TILE: u32 = 20;
const DATA: usize = 16;
const PARITY: usize = 4;
const TIER: FecTierKind = FecTierKind::RsGf256;

/// 以一个 20 × 20 的 RGB 图块为一片，按水平方向连续取出一组。
fn tiles(image: &RgbImage, left: u32, top: u32) -> Vec<Vec<u8>> {
    (0..DATA)
        .map(|index| {
            let x = left + index as u32 * TILE;
            imageops::crop_imm(image, x, top, TILE, TILE)
                .to_image()
                .into_raw()
        })
        .collect()
}

/// 发送端用原图生成校验片。接收端只能使用残图中的完好图块和校验片。
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let original = image::load_from_memory(include_bytes!("../../cover.png"))?.into_rgb8();
    let damaged = image::load_from_memory(include_bytes!("../../missing.png"))?.into_rgb8();
    assert_eq!(original.dimensions(), (1280, 640));
    assert_eq!(original.dimensions(), damaged.dimensions());

    let mut groups = 0;
    let mut recovered = 0;
    let mut differences = 0;
    for top in (0..original.height()).step_by(TILE as usize) {
        for left in (0..original.width()).step_by(TILE as usize * DATA) {
            let expected = tiles(&original, left, top);
            let parity = AdaptiveFecCodec::encode(TIER, &expected, PARITY)?;
            let mut received: Vec<_> = tiles(&damaged, left, top)
                .into_iter()
                .chain(parity)
                .map(Some)
                .collect();
            for offset in [0, 3, 8, 13] {
                let index = (groups * 5 + offset) % DATA;
                let missing = received[index].take().expect("每个缺块只取一次");
                assert!(missing.iter().all(|&byte| byte == 0), "缺块应为黑色");
            }

            // 对照组再抽走第一个校验片，只剩 15 片时必须明确报告分片不足。
            let mut control = received.clone();
            control[DATA] = None;
            assert_eq!(
                AdaptiveFecCodec::decode(TIER, DATA, &mut control),
                Err(FecError::InsufficientShards {
                    needed: DATA,
                    available: DATA - 1,
                })
            );

            recovered += AdaptiveFecCodec::decode(TIER, DATA, &mut received)?;
            for (shard, source) in received.iter().zip(&expected) {
                let bytes = shard.as_ref().expect("每一片都应恢复");
                assert_eq!(bytes.len(), source.len());
                differences += bytes.iter().zip(source).filter(|(a, b)| a != b).count();
            }
            groups += 1;
        }
    }

    assert_eq!(recovered, 512);
    assert_eq!(differences, 0);
    println!(
        "复原 {recovered} 块，逐一比较 {} 个 RGB 字节，差异 {differences}。",
        original.len()
    );
    println!("再拿走一片校验数据，{groups} 组都报告可用分片不足。");
    Ok(())
}
