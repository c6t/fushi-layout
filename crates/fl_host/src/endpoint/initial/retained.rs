//! 页内派发或重排时的整图复用。只处理已成功发布的回复，不参与版面选择。
use super::{Reply, Request, Version};
use crate::Session;
use serde::Deserialize;
use serde_json::json;

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::endpoint) struct RetainedViews {
    document: u64,
    latest: u64,
    earlier: Option<u64>,
}

impl RetainedViews {
    fn includes(self, image: Version) -> bool {
        self.document == image.document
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

impl Delivery {
    pub(in crate::endpoint) fn finish(self, session: &mut Session, reply: &mut Reply) {
        let (Self::View(held), Some(recorded)) = (self, session.recorded.as_mut()) else {
            return;
        };
        let now = recorded.version;
        let image = &mut recorded.current;
        // 新版面从无标识开始。只有逐字节确认这次交付等于本版面整图，才登记一次。
        if reply.png.is_empty()
            || reply.metadata["document"].as_u64() != Some(now.document)
            || reply.metadata["revision"].as_u64() != Some(now.revision)
            || reply.png != image.png
        {
            return;
        }
        reply.metadata["retain_view"] = json!(true);
        let Some(old) = image.delivered.replace(now) else {
            return;
        };
        // 重新加载文档、原地查询同一时刻或客户端已淘汰时都照常送图。
        if old.document == now.document
            && old.revision < now.revision
            && held.is_some_and(|set| set.includes(old))
        {
            reply.metadata["reuse_view"] = json!(old.revision);
            reply.png = Vec::new();
        }
    }
}
