use crate::q::*;

pub fn by_slice(qs: &mut [Q]) {
    qs[0].items.push(Item { v: 1 });
}

pub fn by_loop(qs: &mut [Q]) {
    for q in qs.iter_mut() {
        q.count += 1;
    }
}

pub fn by_array(qs: &mut [Q; 2]) {
    qs[0].inner.n += 1;
}
