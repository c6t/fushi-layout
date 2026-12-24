//! 只让宿主激活当前帧实际发布且允许交互的语义按钮。客户端路径仅作为查找键。
use super::{failed, selector, Endpoint, Error, Reply, Scripts, Update, Version};

impl Endpoint {
    pub(in crate::endpoint) fn activate_button(
        &mut self,
        version: Version,
        path: &str,
    ) -> Result<Reply, Error> {
        let snapshot = self.session.snapshot(version)?;
        let target = snapshot
            .text
            .visible_button(path)
            .ok_or(Error::InvalidRequest)?;
        let Scripts::Running(js, _) = &mut self.scripts else {
            return Err(Error::InvalidRequest);
        };
        // 子框架必须仍可访问并允许脚本。即使辅助功能的焦点位于被覆盖的按钮上，
        // 也只激活该节点，不能用矩形中心重新命中上方无关元素。
        let context = js.target(&target.route).ok_or(Error::InvalidRequest)?;
        let key = selector(&target.local)?;
        let verified = js
            .window(context)
            .with_dom(|live| {
                live.query_selector(live.document, &key)
                    .ok()
                    .flatten()
                    .is_some_and(|id| target.matches(live, id))
            })
            .map_err(failed)?;
        if !verified {
            return Err(Error::InvalidRequest);
        }
        self.event(
            version,
            Update {
                activated: context == 0,
                ..Update::default()
            },
            |page| page.window(context).click(&key),
        )
    }
}
