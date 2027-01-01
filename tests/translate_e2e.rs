use std::sync::atomic::AtomicBool;

use snapflow::runtime::shared_environment;
use snapflow::translate::{Language, LocalTranslator};

/// 本地翻译端到端回归。模型不进入仓库，未配置环境变量时跳过。
#[test]
fn local_translation_end_to_end_when_configured() {
    let Ok(models_root) = std::env::var("SNAPFLOW_TRANSLATE_MODEL_DIR") else {
        eprintln!("Skipping end-to-end translation test: SNAPFLOW_TRANSLATE_MODEL_DIR is not set");
        return;
    };
    let env = shared_environment().expect("failed to initialize ORT environment");
    let mut translator = LocalTranslator::new(env, &models_root, 2);
    let cancel = AtomicBool::new(false);

    let to_zh = translator
        .translate("Hello world", Language::En, Language::Zh, &cancel)
        .expect("en->zh translation failed");
    assert!(!to_zh.trim().is_empty());
    assert!(
        to_zh.chars().any(|ch| matches!(ch as u32, 0x4E00..=0x9FFF)),
        "expected Chinese output, got {to_zh:?}"
    );

    let to_en = translator
        .translate("设置", Language::Zh, Language::En, &cancel)
        .expect("zh->en translation failed");
    assert!(
        to_en.to_ascii_lowercase().contains("setting"),
        "expected English output, got {to_en:?}"
    );

    // 句末标点不应被当作技术 token 保护成英文残留。
    let sentence = translator
        .translate(
            "An open-source, cross-platform browser extension for web page translation. Minimal by design.",
            Language::En,
            Language::Zh,
            &cancel,
        )
        .expect("sentence translation failed");
    assert!(
        sentence.contains("翻译") && !sentence.contains("translation"),
        "expected fully translated Chinese sentence, got {sentence:?}"
    );

    // 纯技术 token 不进入模型翻译，原样保留。
    let technical = translator
        .translate("TypeScript", Language::En, Language::Zh, &cancel)
        .expect("technical token translation failed");
    assert_eq!(technical, "TypeScript");

    // 单词标签不应输出空格分隔的并列近义词（例如“舒服 舒适”）或乱码后缀（例如“取消( L)”）。
    let comfortable = translator
        .translate("Comfortable", Language::En, Language::Zh, &cancel)
        .expect("short label translation failed");
    assert!(
        !comfortable.trim().is_empty() && !comfortable.chars().any(char::is_whitespace),
        "expected one label translation, got {comfortable:?}"
    );
    if translator.uses_kv_cache() {
        let cancel_label = translator
            .translate("Cancel", Language::En, Language::Zh, &cancel)
            .expect("cancel label translation failed");
        assert_eq!(cancel_label, "取消");
    }

    // 批量翻译应保持原始顺序，并正确处理空串、纯技术 token 与长短混合输入。
    let batch = translator
        .translate_batch(
            &[
                "Preferences",
                "",
                "TypeScript",
                "Open SnapFlow settings",
                "An open-source, cross-platform browser extension for web page translation.",
            ],
            Language::En,
            Language::Zh,
            &cancel,
        )
        .expect("batch translation failed");
    assert_eq!(batch.len(), 5);
    assert!(
        batch[0]
            .chars()
            .any(|ch| matches!(ch as u32, 0x4E00..=0x9FFF)),
        "expected Chinese label, got {:?}",
        batch[0]
    );
    assert_eq!(batch[1], "");
    assert_eq!(batch[2], "TypeScript");
    assert!(
        batch[3].contains("SnapFlow"),
        "expected preserved SnapFlow, got {:?}",
        batch[3]
    );
    assert!(
        batch[4].contains("翻译"),
        "expected translated sentence, got {:?}",
        batch[4]
    );
}
