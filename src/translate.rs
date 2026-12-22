use crate::config::{TranslateProviderKind, TranslationConfig};
use crate::db::StoreDb;
use crate::models::{ReadmeBlock, ReadmeBlockKind};
use anyhow::{Context, Result, anyhow};
use futures_util::stream::{self, StreamExt};
use reqwest::Client;
use serde_json::{Value, json};

#[derive(Clone)]
pub struct TranslateEngine {
    http: Client,
    db: StoreDb,
}

impl TranslateEngine {
    pub fn new(db: StoreDb) -> Result<Self> {
        let http = crate::shared_http()?;
        Ok(Self { http, db })
    }

    /// Translates only translatable AST blocks (skipping code blocks, badges, images, hr).
    /// Results are cached in SQLite keyed by content hash + provider + target_lang.
    pub async fn translate_blocks(
        &self,
        repo_key: &str,
        blocks: &[ReadmeBlock],
        cfg: &TranslationConfig,
    ) -> Result<Vec<ReadmeBlock>> {
        if cfg.provider == TranslateProviderKind::Disabled {
            return Ok(blocks.to_vec());
        }

        // Collect (block_index, field_kind, text)
        // field_kind: 0 = text, 1 = secondary (Details body)
        let mut slots: Vec<(usize, u8, String)> = Vec::new();
        for (idx, b) in blocks.iter().enumerate() {
            if cfg.protect_code_blocks && !b.translatable {
                continue;
            }
            if !b.text.trim().is_empty() && b.translatable {
                slots.push((idx, 0, b.text.clone()));
            }
            if b.kind == ReadmeBlockKind::Details && !b.secondary.trim().is_empty() {
                slots.push((idx, 1, b.secondary.clone()));
            }
        }

        if slots.is_empty() {
            return Ok(blocks.to_vec());
        }

        let sources: Vec<String> = slots.iter().map(|(_, _, t)| t.clone()).collect();
        let cache_key = compute_cache_key(repo_key, cfg, &sources);

        let translated_texts = if let Some(cached) = self
            .db
            .get_translation_cache_async(cache_key.clone())
            .await?
        {
            if cached.len() == sources.len() {
                cached
            } else {
                let fresh = self.translate_batch(&sources, cfg).await?;
                let _ = self
                    .db
                    .put_translation_cache_async(
                        cache_key,
                        cfg.provider.as_id().to_string(),
                        cfg.target_lang.clone(),
                        fresh.clone(),
                    )
                    .await;
                fresh
            }
        } else {
            let fresh = self.translate_batch(&sources, cfg).await?;
            let _ = self
                .db
                .put_translation_cache_async(
                    cache_key,
                    cfg.provider.as_id().to_string(),
                    cfg.target_lang.clone(),
                    fresh.clone(),
                )
                .await;
            fresh
        };

        let mut out = blocks.to_vec();
        for ((idx, field, _), tr) in slots.into_iter().zip(translated_texts) {
            if field == 0 {
                out[idx].text = tr;
            } else {
                out[idx].secondary = tr;
            }
        }
        Ok(out)
    }

    pub async fn test_connection(&self, cfg: &TranslationConfig) -> Result<String> {
        if cfg.provider == TranslateProviderKind::Disabled {
            return Ok("Перевод отключён".into());
        }
        let sample = vec!["Fast open-source application store for Linux.".to_string()];
        let res = self.translate_batch(&sample, cfg).await?;
        Ok(res.into_iter().next().unwrap_or_default())
    }

    pub async fn translate_batch(
        &self,
        texts: &[String],
        cfg: &TranslationConfig,
    ) -> Result<Vec<String>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        // Chunk into reasonable batches of 20 items to respect provider limits
        let mut results = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(20) {
            let translated = match cfg.provider {
                TranslateProviderKind::DeepL => self.translate_deepl(chunk, cfg).await?,
                TranslateProviderKind::Google => self.translate_google(chunk, cfg).await?,
                TranslateProviderKind::LibreTranslate => self.translate_libre(chunk, cfg).await?,
                TranslateProviderKind::OpenAi => self.translate_openai(chunk, cfg).await?,
                TranslateProviderKind::Yandex => self.translate_yandex(chunk, cfg).await?,
                TranslateProviderKind::Microsoft => self.translate_microsoft(chunk, cfg).await?,
                TranslateProviderKind::Disabled => chunk.to_vec(),
            };
            results.extend(translated);
        }
        Ok(results)
    }

    async fn translate_deepl(
        &self,
        texts: &[String],
        cfg: &TranslationConfig,
    ) -> Result<Vec<String>> {
        if cfg.api_key.trim().is_empty() {
            return Err(anyhow!("Укажите DeepL API Key в настройках"));
        }
        let endpoint = if cfg.endpoint.trim().is_empty() {
            if cfg.api_key.trim().ends_with(":fx") {
                "https://api-free.deepl.com/v2/translate"
            } else {
                "https://api.deepl.com/v2/translate"
            }
        } else {
            cfg.endpoint.trim()
        };

        let body = json!({
            "text": texts,
            "target_lang": cfg.target_lang.to_uppercase(),
        });

        let resp = self
            .http
            .post(endpoint)
            .timeout(std::time::Duration::from_secs(25))
            .header(
                "Authorization",
                format!("DeepL-Auth-Key {}", cfg.api_key.trim()),
            )
            .json(&body)
            .send()
            .await
            .context("ошибка сети DeepL")?;
        if !resp.status().is_success() {
            return Err(anyhow!("DeepL API вернул HTTP {}", resp.status()));
        }
        let v: Value = resp.json().await?;
        let arr = v["translations"]
            .as_array()
            .ok_or_else(|| anyhow!("Некорректный ответ DeepL"))?;
        Ok(arr
            .iter()
            .map(|item| item["text"].as_str().unwrap_or("").to_string())
            .collect())
    }

    async fn translate_google(
        &self,
        texts: &[String],
        cfg: &TranslationConfig,
    ) -> Result<Vec<String>> {
        // If API key is provided, use official Google Cloud Translation v2 API
        if !cfg.api_key.trim().is_empty() {
            let endpoint =
                if cfg.endpoint.trim().is_empty() || cfg.endpoint.contains("translate_a/single") {
                    "https://translation.googleapis.com/language/translate/v2"
                } else {
                    cfg.endpoint.trim()
                };
            let url = format!("{endpoint}?key={}", cfg.api_key.trim());
            let body = json!({
                "q": texts,
                "target": cfg.target_lang.to_lowercase(),
                "format": "text"
            });
            let resp = self
                .http
                .post(url)
                .timeout(std::time::Duration::from_secs(25))
                .json(&body)
                .send()
                .await?;
            if !resp.status().is_success() {
                return Err(anyhow!("Google Cloud Translate HTTP {}", resp.status()));
            }
            let v: Value = resp.json().await?;
            let arr = v["data"]["translations"]
                .as_array()
                .ok_or_else(|| anyhow!("Некорректный ответ Google Cloud Translate"))?;
            return Ok(arr
                .iter()
                .map(|t| t["translatedText"].as_str().unwrap_or("").to_string())
                .collect());
        }

        // Free Google Translate endpoint: pack short blocks into ~1400-char batches
        // with bounded concurrency (4) and automatic fallback to per-item translation.
        let endpoint = if cfg.endpoint.trim().is_empty() {
            TranslateProviderKind::Google.default_endpoint().to_string()
        } else {
            cfg.endpoint.trim().to_string()
        };
        const SEP: &str = "\n[[[GITSHELF_SEP_9182]]]\n";
        const MAX_BATCH_CHARS: usize = 1400;

        let mut groups: Vec<Vec<(usize, String)>> = Vec::new();
        let mut current: Vec<(usize, String)> = Vec::new();
        let mut current_len = 0usize;
        for (idx, text) in texts.iter().enumerate() {
            let add_len = text.len() + SEP.len();
            if !current.is_empty() && current_len + add_len > MAX_BATCH_CHARS {
                groups.push(std::mem::take(&mut current));
                current_len = 0;
            }
            current.push((idx, text.clone()));
            current_len += add_len;
        }
        if !current.is_empty() {
            groups.push(current);
        }

        let target_lang = cfg.target_lang.clone();
        let mut out = vec![String::new(); texts.len()];
        let results: Vec<Result<Vec<(usize, String)>>> = stream::iter(groups)
            .map(|group| {
                let ep = endpoint.clone();
                let tl = target_lang.clone();
                async move {
                    if group.len() == 1 {
                        let (idx, text) = &group[0];
                        let tr = self.google_gtx_single(&ep, &tl, text).await?;
                        return Ok(vec![(*idx, tr)]);
                    }
                    let combined = group
                        .iter()
                        .map(|(_, t)| t.as_str())
                        .collect::<Vec<_>>()
                        .join(SEP);
                    let tr_combined = self.google_gtx_single(&ep, &tl, &combined).await?;
                    let parts: Vec<&str> = tr_combined.split("[[[GITSHELF_SEP_9182]]]").collect();
                    if parts.len() == group.len() {
                        Ok(group
                            .iter()
                            .zip(parts)
                            .map(|((idx, orig), p)| {
                                let cleaned = p.trim();
                                (
                                    *idx,
                                    if cleaned.is_empty() {
                                        orig.clone()
                                    } else {
                                        cleaned.to_string()
                                    },
                                )
                            })
                            .collect())
                    } else {
                        let mut fallback = Vec::with_capacity(group.len());
                        for (idx, text) in group {
                            let tr = self.google_gtx_single(&ep, &tl, &text).await?;
                            fallback.push((idx, tr));
                        }
                        Ok(fallback)
                    }
                }
            })
            .buffer_unordered(4)
            .collect()
            .await;

        for group_res in results {
            for (idx, translated) in group_res? {
                out[idx] = translated;
            }
        }
        Ok(out)
    }

    async fn google_gtx_single(
        &self,
        endpoint: &str,
        target_lang: &str,
        text: &str,
    ) -> Result<String> {
        let resp = self
            .http
            .get(endpoint)
            .timeout(std::time::Duration::from_secs(25))
            .query(&[
                ("client", "gtx"),
                ("sl", "auto"),
                ("tl", target_lang),
                ("dt", "t"),
                ("q", text),
            ])
            .send()
            .await
            .context("ошибка сети Google Translate")?;
        if !resp.status().is_success() {
            return Err(anyhow!("Google Translate вернул HTTP {}", resp.status()));
        }
        let v: Value = resp.json().await?;
        let mut combined = String::new();
        if let Some(sentences) = v.get(0).and_then(|s| s.as_array()) {
            for seg in sentences {
                if let Some(piece) = seg.get(0).and_then(|p| p.as_str()) {
                    combined.push_str(piece);
                }
            }
        }
        Ok(if combined.is_empty() {
            text.to_string()
        } else {
            combined
        })
    }

    async fn translate_libre(
        &self,
        texts: &[String],
        cfg: &TranslationConfig,
    ) -> Result<Vec<String>> {
        let endpoint = if cfg.endpoint.trim().is_empty() {
            TranslateProviderKind::LibreTranslate.default_endpoint()
        } else {
            cfg.endpoint.trim()
        };
        let mut out = Vec::with_capacity(texts.len());
        for text in texts {
            let mut body = json!({
                "q": text,
                "source": "auto",
                "target": cfg.target_lang.to_lowercase(),
                "format": "text"
            });
            if !cfg.api_key.trim().is_empty() {
                body["api_key"] = json!(cfg.api_key.trim());
            }
            let resp = self
                .http
                .post(endpoint)
                .timeout(std::time::Duration::from_secs(25))
                .json(&body)
                .send()
                .await?;
            if !resp.status().is_success() {
                return Err(anyhow!("LibreTranslate вернул HTTP {}", resp.status()));
            }
            let v: Value = resp.json().await?;
            out.push(
                v["translatedText"]
                    .as_str()
                    .unwrap_or(text.as_str())
                    .to_string(),
            );
        }
        Ok(out)
    }

    async fn translate_openai(
        &self,
        texts: &[String],
        cfg: &TranslationConfig,
    ) -> Result<Vec<String>> {
        let endpoint = if cfg.endpoint.trim().is_empty() {
            TranslateProviderKind::OpenAi.default_endpoint()
        } else {
            cfg.endpoint.trim()
        };
        let model = if cfg.model.trim().is_empty() {
            "gpt-4o-mini"
        } else {
            cfg.model.trim()
        };
        let payload = serde_json::to_string(texts)?;
        let sys = format!(
            "Translate every string in the provided JSON array into language '{}'. Preserve inline backtick code, CLI flags, URLs, and technical names. Respond ONLY with a valid JSON array of translated strings of identical length.",
            cfg.target_lang
        );
        let body = json!({
            "model": model,
            "temperature": 0.1,
            "messages": [
                {"role": "system", "content": sys},
                {"role": "user", "content": payload}
            ]
        });

        let mut req = self
            .http
            .post(endpoint)
            .timeout(std::time::Duration::from_secs(25))
            .json(&body);
        if !cfg.api_key.trim().is_empty() {
            req = req.header("Authorization", format!("Bearer {}", cfg.api_key.trim()));
        }
        let resp = req.send().await?;
        if !resp.status().is_success() {
            return Err(anyhow!("LLM API вернул HTTP {}", resp.status()));
        }
        let v: Value = resp.json().await?;
        let raw_content = v["choices"][0]["message"]["content"]
            .as_str()
            .ok_or_else(|| anyhow!("Пустой ответ LLM"))?
            .trim();
        let cleaned = raw_content
            .trim_start_matches("```json")
            .trim_start_matches("```")
            .trim_end_matches("```")
            .trim();
        let parsed: Vec<String> =
            serde_json::from_str(cleaned).context("LLM вернул невалидный JSON-массив перевода")?;
        if parsed.len() != texts.len() {
            return Err(anyhow!(
                "LLM вернул {} строк вместо {}",
                parsed.len(),
                texts.len()
            ));
        }
        Ok(parsed)
    }

    async fn translate_yandex(
        &self,
        texts: &[String],
        cfg: &TranslationConfig,
    ) -> Result<Vec<String>> {
        if cfg.api_key.trim().is_empty() {
            return Err(anyhow!("Укажите Yandex Cloud API Key"));
        }
        let endpoint = if cfg.endpoint.trim().is_empty() {
            TranslateProviderKind::Yandex.default_endpoint()
        } else {
            cfg.endpoint.trim()
        };
        let mut body = json!({
            "targetLanguageCode": cfg.target_lang.to_lowercase(),
            "texts": texts,
        });
        if !cfg.folder_id.trim().is_empty() {
            body["folderId"] = json!(cfg.folder_id.trim());
        }
        let resp = self
            .http
            .post(endpoint)
            .timeout(std::time::Duration::from_secs(25))
            .header("Authorization", format!("Api-Key {}", cfg.api_key.trim()))
            .json(&body)
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(anyhow!("Yandex Translate HTTP {}", resp.status()));
        }
        let v: Value = resp.json().await?;
        let arr = v["translations"]
            .as_array()
            .ok_or_else(|| anyhow!("Некорректный ответ Yandex Translate"))?;
        Ok(arr
            .iter()
            .map(|t| t["text"].as_str().unwrap_or("").to_string())
            .collect())
    }

    async fn translate_microsoft(
        &self,
        texts: &[String],
        cfg: &TranslationConfig,
    ) -> Result<Vec<String>> {
        if cfg.api_key.trim().is_empty() {
            return Err(anyhow!("Укажите Microsoft Translator API Key"));
        }
        let base = if cfg.endpoint.trim().is_empty() {
            TranslateProviderKind::Microsoft.default_endpoint()
        } else {
            cfg.endpoint.trim()
        };
        let sep = if base.contains('?') { '&' } else { '?' };
        let url = format!("{base}{sep}to={}", cfg.target_lang.to_lowercase());
        let body: Vec<Value> = texts.iter().map(|t| json!({ "Text": t })).collect();
        let mut req = self
            .http
            .post(url)
            .timeout(std::time::Duration::from_secs(25))
            .header("Ocp-Apim-Subscription-Key", cfg.api_key.trim())
            .json(&body);
        if !cfg.folder_id.trim().is_empty() {
            req = req.header("Ocp-Apim-Subscription-Region", cfg.folder_id.trim());
        }
        let resp = req.send().await?;
        if !resp.status().is_success() {
            return Err(anyhow!("Microsoft Translator HTTP {}", resp.status()));
        }
        let arr: Vec<Value> = resp.json().await?;
        Ok(arr
            .iter()
            .map(|item| {
                item["translations"][0]["text"]
                    .as_str()
                    .unwrap_or("")
                    .to_string()
            })
            .collect())
    }
}

fn compute_cache_key(repo_key: &str, cfg: &TranslationConfig, sources: &[String]) -> String {
    let mut parts: Vec<&str> = Vec::with_capacity(sources.len() + 6);
    parts.push(repo_key);
    parts.push(cfg.provider.as_id());
    parts.push(cfg.target_lang.trim());
    parts.push(cfg.endpoint.trim());
    parts.push(cfg.model.trim());
    parts.push(cfg.folder_id.trim());
    for s in sources {
        parts.push(s.as_str());
    }
    let digest = crate::http::stable_hash_hex(&parts);
    format!(
        "{}:{}:{}:{}",
        repo_key,
        cfg.provider.as_id(),
        cfg.target_lang,
        &digest[..16]
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn deepl_translates_text_skips_code_and_uses_sqlite_cache() {
        let server = MockServer::start().await;
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("tr.db")).unwrap();
        let engine = TranslateEngine::new(db).unwrap();

        Mock::given(method("POST"))
            .and(path("/v2/translate"))
            .and(header("Authorization", "DeepL-Auth-Key secret:fx"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "translations": [
                    { "text": "Быстрый прокси" },
                    { "text": "Экономит токены." }
                ]
            })))
            .expect(1) // Must be called ONCE; second call must hit SQLite cache!
            .mount(&server)
            .await;

        let blocks = vec![
            ReadmeBlock {
                kind: ReadmeBlockKind::Heading,
                level: 1,
                text: "Fast proxy".into(),
                secondary: String::new(),
                url: String::new(),
                dark_url: String::new(),
                checked: -1,
                translatable: true,
            },
            ReadmeBlock {
                kind: ReadmeBlockKind::CodeBlock,
                level: 0,
                text: "rtk init --global".into(),
                secondary: "bash".into(),
                url: String::new(),
                dark_url: String::new(),
                checked: -1,
                translatable: false,
            },
            ReadmeBlock {
                kind: ReadmeBlockKind::Paragraph,
                level: 0,
                text: "Saves tokens.".into(),
                secondary: String::new(),
                url: String::new(),
                dark_url: String::new(),
                checked: -1,
                translatable: true,
            },
        ];

        let cfg = TranslationConfig {
            provider: TranslateProviderKind::DeepL,
            target_lang: "ru".into(),
            api_key: "secret:fx".into(),
            endpoint: format!("{}/v2/translate", server.uri()),
            protect_code_blocks: true,
            ..Default::default()
        };

        let tr1 = engine
            .translate_blocks("rtk-ai/rtk", &blocks, &cfg)
            .await
            .unwrap();
        assert_eq!(tr1[0].text, "Быстрый прокси");
        assert_eq!(tr1[1].text, "rtk init --global"); // Code untouched!
        assert_eq!(tr1[2].text, "Экономит токены.");

        // Second call hits SQLite cache (mock expects only 1 HTTP hit)
        let tr2 = engine
            .translate_blocks("rtk-ai/rtk", &blocks, &cfg)
            .await
            .unwrap();
        assert_eq!(tr1, tr2);
    }

    #[tokio::test]
    async fn free_google_translate_batches_multiple_blocks_into_one_request() {
        let server = MockServer::start().await;
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("tr_google.db")).unwrap();
        let engine = TranslateEngine::new(db).unwrap();

        Mock::given(method("GET"))
            .and(path("/translate_a/single"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([[
                ["Первый блок\n[[[GITSHELF_SEP_9182]]]\nВторой блок\n[[[GITSHELF_SEP_9182]]]\nТретий блок", "orig"]
            ]])))
            .expect(1)
            .mount(&server)
            .await;

        let cfg = TranslationConfig {
            provider: TranslateProviderKind::Google,
            target_lang: "ru".into(),
            api_key: String::new(),
            endpoint: format!("{}/translate_a/single", server.uri()),
            ..Default::default()
        };

        let out = engine
            .translate_batch(&["First".into(), "Second".into(), "Third".into()], &cfg)
            .await
            .unwrap();
        assert_eq!(out, vec!["Первый блок", "Второй блок", "Третий блок"]);
    }

    #[test]
    fn cache_key_varies_by_model_endpoint_and_folder_id() {
        let base = TranslationConfig {
            provider: TranslateProviderKind::OpenAi,
            target_lang: "ru".into(),
            endpoint: "https://api.openai.com/v1/chat/completions".into(),
            model: "gpt-4o-mini".into(),
            folder_id: "f1".into(),
            ..Default::default()
        };
        let mut diff_model = base.clone();
        diff_model.model = "gpt-4o".into();
        let mut diff_endpoint = base.clone();
        diff_endpoint.endpoint = "https://openrouter.ai/api/v1/chat/completions".into();
        let mut diff_folder = base.clone();
        diff_folder.folder_id = "f2".into();

        let src = vec!["Hello world".to_string()];
        let k_base = compute_cache_key("org/app", &base, &src);
        assert_ne!(k_base, compute_cache_key("org/app", &diff_model, &src));
        assert_ne!(k_base, compute_cache_key("org/app", &diff_endpoint, &src));
        assert_ne!(k_base, compute_cache_key("org/app", &diff_folder, &src));
    }
}
