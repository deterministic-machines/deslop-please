pub struct Secret { pub(crate) bits: u64 }
impl Secret { pub fn use_it(&self, n: u64) -> u64 { self.bits ^ n } }

pub struct Key {
    private: Secret,
    public_der: Vec<u8>,
    parts: Vec<Secret>,
}
impl Key {
    pub fn new() -> Key { Key { private: Secret { bits: 1 }, public_der: Vec::new(), parts: Vec::new() } }
    pub fn private(&self) -> &Secret { &self.private }
    pub fn public_der(&self) -> &[u8] { &self.public_der }
    pub fn parts(&self) -> &[Secret] { &self.parts }
}
