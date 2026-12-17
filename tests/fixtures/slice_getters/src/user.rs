use crate::key::Key;

pub fn finish(key: &Key) -> u64 {
    key.private().use_it(key.public_der().len() as u64) + key.parts().len() as u64
}
