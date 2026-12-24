//! DOM §6 的过滤、双向遍历和预移除语义。测试通过公开脚本接口观察节点身份和游标。
use fl_script::{ScriptConfig, ScriptSession};

const HTML: &str = "<main id='r'><div id='a'><i id='x'>甲</i><b id='y'>乙</b></div>\
<section id='b'><u id='z'>丙</u></section><!--注--><p id='c'>丁</p></main>";

fn run(script: &str) -> String {
    let mut session = ScriptSession::new(HTML, ScriptConfig::default()).unwrap();
    session
        .eval_script(&format!(
            r#"const get = id => document.getElementById(id);
const r = get('r'), a = get('a'), b = get('b'), c = get('c'), x = get('x'), y = get('y');
const F = NodeFilter;
function failure(fn) {{ try {{ fn(); return 'ok'; }} catch (e) {{ return e.name; }} }}
{script}"#
        ))
        .unwrap()
}

#[test]
fn tree_walker_skips_containers_and_prunes_rejected_subtrees_in_both_directions() {
    let out = run(r#"
        const filter = { acceptNode(node) {
            if (this !== filter || node.nodeType !== 1) throw Error('filter context');
            if (node === a) return F.FILTER_SKIP;
            return node === b ? F.FILTER_REJECT : F.FILTER_ACCEPT;
        }};
        const w = document.createTreeWalker(r, F.SHOW_ELEMENT, filter);
        const steps = [w instanceof TreeWalker, w.filter === filter, w.currentNode === w.root,
            w.firstChild().id, w.nextSibling().id, w.nextSibling().id, w.nextSibling() === null,
            w.previousSibling().id, w.parentNode().id, w.lastChild().id, w.previousNode().id,
            w.previousNode().id, w.previousNode().id, w.previousNode() === null];
        for (let n; n = w.nextNode();) steps.push(n.id);
        steps.join()
        "#);
    assert_eq!(out, "true,true,true,x,y,c,true,y,r,c,y,x,r,true,x,y,c");
}

#[test]
fn tree_walker_follows_current_edges_and_masks_real_node_types() {
    let out = run(r#"
        const w = document.createTreeWalker(r, F.SHOW_TEXT | F.SHOW_COMMENT);
        const values = [w.whatToShow, w.firstChild().nodeValue];
        x.appendChild(document.createTextNode('增'));
        b.remove();
        y.nodeType = 3;
        for (let n; n = w.nextSibling();) values.push(n.nodeValue);
        w.currentNode = r;
        values.push(w.lastChild().nodeValue, w.previousSibling().nodeValue);
        const f = document.createDocumentFragment();
        f.appendChild(x); f.appendChild(c);
        const v = document.createTreeWalker(f, -1);
        values.push(v.whatToShow, v.nextNode() === x, v.nextNode().nodeValue, v.filter === null);
        values.join()
        "#);
    assert_eq!(out, "132,甲,增,乙,注,丁,丁,注,4294967295,true,甲,true");
}

#[test]
fn callbacks_cannot_reenter_or_forge_references_and_throwing_does_not_poison_filter() {
    let out = run(r#"
        const v = document.createTreeWalker(r, undefined, () => {
            if (first) { first = false; return v.nextNode(); }
            return 65537;
        });
        let first = true;
        const fake = { _id: x._id, nodeType: 1 };
        const steps = [failure(() => v.nextNode()), v.currentNode === r, v.nextNode() === a,
            failure(() => v.currentNode = fake), failure(() => new TreeWalker()),
            failure(() => document.createNodeIterator(fake)),
            failure(() => document.createTreeWalker(r, 1, 0)),
            failure(() => TreeWalker.prototype.nextNode.call({})),
            failure(() => document.createTreeWalker.call(x, r)),
            failure(() => document.createNodeIterator(r, 1n))];
        const it = document.createNodeIterator(r, F.SHOW_ELEMENT, {
            get acceptNode() { if (!first) { first = true; throw new Error('x'); } return () => 1; }
        });
        steps.push(failure(() => it.nextNode()), it.nextNode() === r);
        steps.join()
        "#);
    assert_eq!(
        out,
        "InvalidStateError,true,true,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,Error,true"
    );
}

#[test]
fn iterator_reject_keeps_descendants_and_removal_reanchors_the_cursor() {
    let out = run(r#"
        const it = document.createNodeIterator(r, F.SHOW_ELEMENT, n => n === a ? 2 : 1);
        const steps = [it instanceof NodeIterator, it.pointerBeforeReferenceNode,
            it.nextNode().id, it.nextNode().id, it.previousNode().id];
        a.remove();
        steps.push(it.referenceNode.id, it.pointerBeforeReferenceNode, it.nextNode().id);
        it.detach();
        r.appendChild(b);
        steps.push(it.referenceNode.id, it.pointerBeforeReferenceNode, it.nextNode().id);
        r.innerHTML = '<em id="n"></em>';
        steps.push(it.referenceNode.id, it.pointerBeforeReferenceNode, it.nextNode().id,
            it.previousNode().id, it.previousNode().id, it.previousNode() === null);
        steps.join()
        "#);
    assert_eq!(out, "true,true,r,x,x,b,true,b,r,false,c,r,false,n,n,r,true");
}

#[test]
fn iterator_adjusts_candidate_during_filter_and_ignores_failed_removals() {
    let out = run(r#"
        const it = document.createNodeIterator(r, F.SHOW_ELEMENT, n => {
            if (n === x) a.remove();
            return 1;
        });
        const steps = [it.nextNode().id, it.nextNode().id, it.nextNode().id, it.referenceNode.id,
            it.nextNode().id, failure(() => x.removeChild(b)), it.referenceNode.id,
            failure(() => b.appendChild(r)), it.referenceNode.id, it.nextNode().id];
        const other = document.createNodeIterator(b, F.SHOW_ELEMENT);
        other.nextNode();
        r.textContent = '替换';
        steps.push(other.nextNode().id, it.referenceNode.id, it.nextNode() === null);
        steps.join()
        "#);
    assert_eq!(
        out,
        "r,a,x,r,b,NotFoundError,b,HierarchyRequestError,b,z,z,r,true"
    );
}

#[test]
fn iterator_accounts_for_fragment_insertion_and_sibling_moves_in_replacements() {
    let out = run(r#"
        const f = document.createDocumentFragment();
        f.appendChild(a); f.appendChild(b);
        const it = document.createNodeIterator(f, F.SHOW_ELEMENT);
        it.nextNode(); it.nextNode();
        r.insertBefore(f, c);
        const steps = [it.referenceNode === f, it.pointerBeforeReferenceNode, it.nextNode() === null];
        const inside = document.createNodeIterator(r, F.SHOW_ELEMENT);
        inside.nextNode(); inside.nextNode(); inside.nextNode(); inside.previousNode();
        r.replaceChild(b, a);
        steps.push(inside.referenceNode.id, inside.pointerBeforeReferenceNode, inside.nextNode().id);
        steps.join()
        "#);
    assert_eq!(out, "true,false,true,c,true,c");
}
