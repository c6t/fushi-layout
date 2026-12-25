//! 独立脚本选型基准使用的无布局会话。由基准单独开启，不属于宿主接口。

use crate::dom::{NodeId, ScriptDom};
use crate::{ConsoleReport, ScriptConfig};

/// 复用生产会话安装模块后的两段源码。未配置排版提供者，沿用静态滚动入口。
pub fn sources(config: &ScriptConfig) -> (&'static str, &'static str) {
    (super::compact_dom_shim(config), super::compact_anim_shim())
}

pub fn inline_style_disabled(dom: &mut ScriptDom, id: NodeId, value: Option<bool>) -> Option<bool> {
    dom.inline_style_disabled(id, value)
}

/// 两端都不注入排版快照，不能把近似的元素尺寸当作实际命中结果。
pub fn elements_at(dom: &ScriptDom, point: [f64; 2], first_only: bool) -> Vec<NodeId> {
    crate::layout_bridge::LayoutCache::default()
        .elements_at(dom, 0, "", point, first_only)
        .into_iter()
        .filter_map(|handle| dom.resolve(handle).ok())
        .collect()
}

pub fn console_message(report: &mut ConsoleReport, level: &str, depth: usize, elapsed: u64) {
    super::record_console(report, level, depth, elapsed);
}

/// 每个 Boa 会话有自己的同步状态，动画启动、取消及计时均由生产实现处理。
#[derive(Default)]
pub struct Animations(crate::anim::AnimState);

impl Animations {
    pub fn sync(&mut self, dom: &ScriptDom) -> impl serde::Serialize {
        crate::anim::sync(dom, &mut self.0)
    }
}
