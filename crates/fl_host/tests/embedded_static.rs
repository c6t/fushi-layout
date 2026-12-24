//! 静态宿主的文档间定位只能复用本次已经授权且完成绘制的本地子视口。
use fl_host::{ResourceKind, ResourceProvider, Session, View};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Files(Mutex<Vec<String>>);

impl ResourceProvider for Files {
    fn read(&self, kind: ResourceKind, key: &str, _: u64) -> Option<Vec<u8>> {
        if kind != ResourceKind::Frame {
            return None;
        }
        self.0.lock().unwrap().push(key.to_owned());
        match key {
            "folder/child.html" => Some(b"<!doctype html><iframe src='../inner.html' width='64' height='32' style='border:0'></iframe>".to_vec()),
            "inner.html" => Some(b"<!doctype html><body><span id='end'>text</span>".to_vec()),
            _ => None,
        }
    }
}

#[test]
fn retained_frame_coordinates_only_include_authorized_local_files() {
    let mut host = Session::default();
    let files = Arc::new(Files::default());
    let v=host.load_package(concat!(
        "<!doctype html><style>iframe{width:100px;height:60px;border:0;display:block}</style><body>",
        "<iframe sandbox src='inner.html'></iframe>",
        "<iframe srcdoc='<p>srcdoc</p>' src='inner.html'></iframe>",
        "<iframe src='data:text/html,local'></iframe>",
        "<iframe src='missing.html'></iframe>",
        "<iframe src='folder/child.html' sandbox='allow-same-origin' style='transform:translateX(22px)'></iframe>",
    ),files.clone(),View::default()).unwrap();
    let requests = files.0.lock().unwrap().clone();
    for _ in 0..2 {
        let root = &host.snapshot(v).unwrap().layout;
        let mut views = root
            .hit_map
            .regions()
            .iter()
            .filter_map(|r| r.embedded_view());
        let first = views.next().unwrap();
        assert_eq!(first.document.ordinal, 4);
        assert!(views.next().is_none());
        let layout = &first.document.layout;
        assert_eq!(layout.layout_dump.meta.viewport.width, 100.);
        assert_eq!(layout.layout_dump.meta.viewport.height, 60.);
        let second = layout
            .hit_map
            .regions()
            .iter()
            .find_map(|r| r.embedded_view())
            .unwrap();
        assert_eq!(second.document.ordinal, 0);
        assert_eq!(second.document.layout.layout_dump.meta.viewport.width, 64.);
        assert!(second.document.layout.display_list.items.is_empty());
        let box_node = &second.document.layout.layout_dump.root;
        assert!(box_node
            .children
            .iter()
            .any(|c| c.tag == "body" && c.children.iter().any(|n| n.tag == "span")));
    }
    assert_eq!(*files.0.lock().unwrap(), requests);
}
