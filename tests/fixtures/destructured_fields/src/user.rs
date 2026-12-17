use crate::q::*;

pub fn by_let(q: &mut Q) {
    let Q { items, .. } = q;
    items.push(Item { v: 1 });
}

pub fn by_ref_mut(q: &mut Q) {
    let Q { ref mut count, .. } = *q;
    *count += 1;
}

pub fn by_match(q: &mut Q) {
    match q {
        Q { inner, .. } => inner.bump(),
    }
}

pub struct Holder<'a> {
    pub q: &'a mut Q,
}

pub fn by_parameter(Holder { q }: Holder<'_>) {
    q.flag = true;
}

pub fn by_if_let(q: Option<&mut Q>) {
    if let Some(Q { log, .. }) = q {
        log.push(Item { v: 2 });
    }
}

pub fn by_getters(r: &mut R) {
    r.items.push(Item { v: 3 });
    r.count += 1;
}
