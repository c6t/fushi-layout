//! 页内派发或重排时的整图复用。只处理已成功发布的回复，不参与版面选择。
use super::{Error, Reply, Request, Version};
use crate::Session;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::endpoint) struct RetainedViews {
    document: u64,
    latest: u64,
    earlier: Option<u64>,
    #[serde(default)]
    reading: bool,
}

impl RetainedViews {
    fn includes(self, image: Version, now: Version) -> bool {
        self.document == image.document
            && self.document == now.document
            && self.latest.checked_add(1) == Some(now.revision)
            && self.earlier.is_none_or(|v| v < self.latest)
            && (self.latest == image.revision || self.earlier == Some(image.revision))
    }
}

pub(in crate::endpoint) enum Delivery {
    Other,
    View(Option<RetainedViews>),
}

impl Request {
    pub(in crate::endpoint) fn view_delivery(&self) -> Delivery {
        match self {
            Self::Load { .. }
            | Self::LoadChapter { .. }
            | Self::LoadInteractive { .. }
            | Self::LoadRealtime { .. } => Delivery::View(None),
            Self::Activate { retained_views, .. }
            | Self::SetValue { retained_views, .. }
            | Self::Reflow { retained_views, .. }
            | Self::Tick { retained_views, .. } => Delivery::View(*retained_views),
            _ => Delivery::Other,
        }
    }
}

impl Reply {
    fn matches(&self, version: Version) -> bool {
        self.metadata["document"].as_u64() == Some(version.document)
            && self.metadata["revision"].as_u64() == Some(version.revision)
    }
}

impl Delivery {
    pub(in crate::endpoint) fn finish(
        self,
        session: &mut Session,
        reply: &mut Reply,
    ) -> Result<(), Error> {
        self.retain(session, reply);
        // 老客户端、重载、未持有及脚本滚动转整图等路径仍交付完整节点。
        if reply.metadata.get("semantics") == Some(&Value::Null) {
            let doc = session
                .document
                .as_ref()
                .filter(|doc| reply.matches(doc.snapshot.version))
                .ok_or(Error::Stale)?;
            reply.metadata["semantics"] = doc.snapshot.reading_metadata();
        }
        Ok(())
    }

    fn retain(self, session: &mut Session, reply: &mut Reply) {
        let (Self::View(held), Some(recorded)) = (self, session.recorded.as_mut()) else {
            return;
        };
        let now = recorded.version;
        let image = &mut recorded.current;
        // 新版面从无标识开始。只有逐字节确认这次交付等于本版面整图，才登记一次。
        if reply.png.is_empty() || !reply.matches(now) || reply.png != image.png {
            return;
        }
        reply.metadata["retain_view"] = json!(true);
        let deferred = reply.metadata.get("semantics") == Some(&Value::Null);
        if deferred || reply.metadata["semantics"].is_array() {
            reply.metadata["retain_reading"] = json!(true);
        }
        let Some(old) = image.delivered.replace(now) else {
            return;
        };
        // 重新加载文档、原地查询同一时刻或客户端已淘汰时都照常送图。
        let Some(offer) = held.filter(|set| set.includes(old, now)) else {
            return;
        };
        reply.metadata["reuse_view"] = json!(old.revision);
        reply.png = Vec::new();
        // 交付标识随 Contents 与快照一起保存和还原。即使图片逐字节相同，
        // 新排版也没有旧标识，不能据此跳过标签、朗读顺序或文字边界的更新。
        if deferred && offer.reading {
            reply.metadata["reuse_reading"] = json!(old.revision);
            if let Some(fields) = reply.metadata.as_object_mut() {
                fields.remove("semantics");
            }
        }
    }
}
