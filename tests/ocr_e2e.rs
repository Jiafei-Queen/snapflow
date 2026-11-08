use std::sync::atomic::AtomicBool;

use snapflow::image::ImageRef;
use snapflow::ocr::OcrEngine;

/// 端到端回归。模型与样例图不进入仓库，未配置环境变量时跳过。
#[test]
fn ocr_end_to_end_when_configured() {
    let Ok(model_dir) = std::env::var("SNAPFLOW_MODEL_DIR") else {
        eprintln!("跳过端到端 OCR 测试：未设置 SNAPFLOW_MODEL_DIR");
        return;
    };
    let Ok(image_path) = std::env::var("SNAPFLOW_OCR_TEST_IMAGE") else {
        eprintln!("跳过端到端 OCR 测试：未设置 SNAPFLOW_OCR_TEST_IMAGE");
        return;
    };

    let rgba = image::open(&image_path)
        .expect("读取测试图片失败")
        .to_rgba8();
    let (width, height) = rgba.dimensions();
    let mut bgra = Vec::with_capacity(width as usize * height as usize * 4);
    for pixel in rgba.pixels() {
        bgra.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
    }

    let env = ort::environment::init()
        .with_name("snapflow-test")
        .build()
        .expect("初始化 ORT 环境失败");
    let mut engine = OcrEngine::open(&env, &model_dir).expect("加载 OCR 模型失败");
    let image = ImageRef::new(&bgra, width, height, ImageRef::bgra_stride(width));
    let output = engine
        .run(image, &AtomicBool::new(false))
        .expect("OCR 运行失败");

    assert!(!output.blocks.is_empty(), "未识别出任何文本");
    for block in &output.blocks {
        println!("{}", block.text);
    }
}
