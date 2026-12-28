//! The addresses of a Bitcoin wallet, from its extended public key. They are worked out here, so that the key itself
//! never leaves the app: whoever has it can see everything the wallet ever does.

use hmac::{Hmac, KeyInit, Mac};
use k256::elliptic_curve::PrimeField;
use k256::elliptic_curve::group::{Group, GroupEncoding};
use k256::{ProjectivePoint, PublicKey, Scalar};
use ripemd::Ripemd160;
use sha2::{Digest, Sha256, Sha512};

const BASE58: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
const BECH32: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";

/// The kinds of addresses that wallets with one key use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Script {
    /// 1...
    Legacy,
    /// 3...
    Nested,
    /// bc1q...
    Segwit,
    /// bc1p...
    Taproot,
}

impl Script {
    pub const ALL: [Self; 4] = [Self::Segwit, Self::Taproot, Self::Nested, Self::Legacy];

    pub fn name(self) -> &'static str {
        match self {
            Self::Legacy => "legacy",
            Self::Nested => "nested",
            Self::Segwit => "segwit",
            Self::Taproot => "taproot",
        }
    }

    pub fn by_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|script| script.name() == name)
    }
}

/// A public key from which others can be made.
#[derive(Clone, Copy)]
struct Node {
    point: ProjectivePoint,
    chain: [u8; 32],
}

pub struct Key {
    node: Node,
    /// The kinds of addresses that it can stand for.
    pub scripts: &'static [Script],
}

/// One of the two lists of addresses of a wallet: 0 for those that receive, and 1 for change.
pub struct Chain(Node);

impl Key {
    /// Reads what a wallet shows as xpub, ypub or zpub. `Err` can be shown to the user, and never repeats the key.
    pub fn parse(text: &str) -> Result<Self, &'static str> {
        const UNREADABLE: &str =
            "This is not a complete xpub, ypub or zpub. Copy it again from your wallet";
        let bytes = from_base58(text).ok_or(UNREADABLE)?;
        let (content, checksum) = bytes.split_at_checked(78).ok_or(UNREADABLE)?;
        if !double_sha(content).starts_with(checksum) || checksum.len() != 4 {
            return Err(UNREADABLE);
        }
        let (version, rest) = content.split_first_chunk::<4>().ok_or(UNREADABLE)?;
        let scripts: &[Script] = match version {
            // Many wallets write xpub for every kind.
            [0x04, 0x88, 0xb2, 0x1e] => &Script::ALL,
            [0x04, 0x9d, 0x7c, 0xb2] => &[Script::Nested],
            [0x04, 0xb2, 0x47, 0x46] => &[Script::Segwit],
            [0x04, 0x88, 0xad, 0xe4] | [0x04, 0x9d, 0x78, 0x78] | [0x04, 0xb2, 0x43, 0x0c] => {
                return Err(
                    "This is a PRIVATE key, which can spend your coins. It was not saved. Never give it to anybody, and use the public key (xpub, ypub or zpub)",
                );
            }
            _ => return Err("Only xpub, ypub and zpub keys of wallets with one signature work"),
        };
        // Depth, parent and number of the key come first.
        let (chain, point) = rest
            .get(9..)
            .and_then(|rest| rest.split_first_chunk::<32>())
            .ok_or(UNREADABLE)?;
        let point = PublicKey::from_sec1_bytes(point).map_err(|_| UNREADABLE)?;
        Ok(Self {
            node: Node {
                point: point.to_projective(),
                chain: *chain,
            },
            scripts,
        })
    }

    pub fn chain(&self, number: u32) -> Option<Chain> {
        self.node.child(number).map(Chain)
    }
}

impl Chain {
    pub fn address(&self, number: u32, script: Script) -> Option<String> {
        address(&self.0.child(number)?.point, script)
    }
}

impl Node {
    /// BIP 32. None for one number in 2^127, which wallets skip.
    fn child(&self, number: u32) -> Option<Self> {
        let mut mac = Hmac::<Sha512>::new_from_slice(&self.chain).ok()?;
        mac.update(&compressed(&self.point)?);
        mac.update(&number.to_be_bytes());
        let mac = mac.finalize().into_bytes();
        let (left, right) = mac.split_first_chunk::<32>()?;
        let point = ProjectivePoint::GENERATOR * scalar(*left)? + self.point;
        Some(Self {
            point,
            chain: right.try_into().ok()?,
        })
    }
}

fn scalar(bytes: [u8; 32]) -> Option<Scalar> {
    Option::from(Scalar::from_repr(bytes.into()))
}

fn compressed(point: &ProjectivePoint) -> Option<[u8; 33]> {
    if bool::from(point.is_identity()) {
        return None;
    }
    Some(point.to_affine().to_bytes().into())
}

fn address(point: &ProjectivePoint, script: Script) -> Option<String> {
    let key = compressed(point)?;
    Some(match script {
        Script::Legacy => to_base58_checked(0x00, &hash160(&key)),
        Script::Nested => {
            let program = [&[0x00, 0x14], hash160(&key).as_slice()].concat();
            to_base58_checked(0x05, &hash160(&program))
        }
        Script::Segwit => segwit(0, &hash160(&key)),
        // BIP 86: the key is changed by its own hash. Of the two points with the same x, the even one counts.
        Script::Taproot => {
            let (_, x) = key.split_first()?;
            let tag = Sha256::digest(b"TapTweak");
            let tweak = Sha256::new()
                .chain_update(tag)
                .chain_update(tag)
                .chain_update(x)
                .finalize();
            let even = [&[0x02], x].concat();
            let even = PublicKey::from_sec1_bytes(&even).ok()?.to_projective();
            let output = even + ProjectivePoint::GENERATOR * scalar(tweak.into())?;
            segwit(1, compressed(&output)?.split_first()?.1)
        }
    })
}

fn hash160(bytes: &[u8]) -> [u8; 20] {
    Ripemd160::digest(Sha256::digest(bytes)).into()
}

fn double_sha(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(Sha256::digest(bytes)).into()
}

fn from_base58(text: &str) -> Option<Vec<u8>> {
    // An extended key has 111. The time grows with the square of the length.
    if text.is_empty() || text.len() > 120 {
        return None;
    }
    // The last byte first.
    let mut bytes: Vec<u8> = Vec::new();
    for letter in text.bytes() {
        let mut carry = BASE58.iter().position(|known| *known == letter)?;
        for byte in &mut bytes {
            carry += usize::from(*byte) * 58;
            *byte = u8::try_from(carry % 256).ok()?;
            carry /= 256;
        }
        while carry > 0 {
            bytes.push(u8::try_from(carry % 256).ok()?);
            carry /= 256;
        }
    }
    bytes.extend(text.bytes().take_while(|letter| *letter == b'1').map(|_| 0));
    bytes.reverse();
    Some(bytes)
}

fn to_base58_checked(version: u8, hash: &[u8]) -> String {
    let mut bytes = [&[version], hash].concat();
    let checksum = double_sha(&bytes);
    bytes.extend(checksum.iter().take(4));
    let mut digits: Vec<usize> = Vec::new();
    for byte in &bytes {
        let mut carry = usize::from(*byte);
        for digit in &mut digits {
            carry += *digit * 256;
            *digit = carry % 58;
            carry /= 58;
        }
        while carry > 0 {
            digits.push(carry % 58);
            carry /= 58;
        }
    }
    digits.extend(bytes.iter().take_while(|byte| **byte == 0).map(|_| 0));
    let letters = digits.iter().rev().filter_map(|digit| BASE58.get(*digit));
    letters.map(|letter| char::from(*letter)).collect()
}

/// BIP 173, and BIP 350 for versions after 0.
fn segwit(version: u8, program: &[u8]) -> String {
    let mut data = vec![version];
    let (mut waiting, mut bits) = (0u32, 0);
    for byte in program {
        waiting = waiting << 8 | u32::from(*byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            data.push((waiting >> bits & 31) as u8);
        }
        waiting &= (1 << bits) - 1;
    }
    if bits > 0 {
        data.push((waiting << (5 - bits) & 31) as u8);
    }
    // "bc", as the checksum counts it.
    let checked = [3, 3, 0, 2, 3].iter().chain(&data).chain(&[0; 6]);
    let sum = checksum(checked.copied()) ^ if version == 0 { 1 } else { 0x2bc8_30a3 };
    data.extend((0..6).map(|place| (sum >> (5 * (5 - place)) & 31) as u8));
    let letters = data
        .iter()
        .filter_map(|five| BECH32.get(usize::from(*five)));
    let letters = letters.map(|letter| char::from(*letter));
    "bc1".chars().chain(letters).collect()
}

fn checksum(values: impl Iterator<Item = u8>) -> u32 {
    const PARTS: [u32; 5] = [
        0x3b6a_57b2,
        0x2650_8e6d,
        0x1ea1_19fa,
        0x3d42_33dd,
        0x2a14_62b3,
    ];
    values.fold(1, |sum, value| {
        let mixed = (sum & 0x1ff_ffff) << 5 ^ u32::from(value);
        let parts = PARTS.iter().enumerate();
        parts
            .filter(|(place, _)| sum >> 25 >> place & 1 == 1)
            .fold(mixed, |sum, (_, part)| sum ^ part)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // The examples of BIP 84 and BIP 86, made from the words "abandon abandon ... about".
    pub const ZPUB: &str = "zpub6rFR7y4Q2AijBEqTUquhVz398htDFrtymD9xYYfG1m4wAcvPhXNfE3EfH1r1ADqtfSdVCToUG868RvUUkgDKf31mGDtKsAYz2oz2AGutZYs";
    const TAPROOT: &str = "xpub6BgBgsespWvERF3LHQu6CnqdvfEvtMcQjYrcRzx53QJjSxarj2afYWcLteoGVky7D3UKDP9QyrLprQ3VCECoY49yfdDEHGCtMMj92pReUsQ";

    fn first(key: &str, chain: u32, number: u32, script: Script) -> String {
        let chain = Key::parse(key).unwrap().chain(chain).unwrap();
        chain.address(number, script).unwrap()
    }

    #[test]
    fn addresses_of_the_standards() {
        for (chain, number, wanted) in [
            (0, 0, "bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu"),
            (0, 1, "bc1qnjg0jd8228aq7egyzacy8cys3knf9xvrerkf9g"),
            (1, 0, "bc1q8c6fshw2dlwun7ekn9qwf37cu2rn755upcp6el"),
        ] {
            assert_eq!(first(ZPUB, chain, number, Script::Segwit), wanted);
        }
        for (chain, number, wanted) in [
            (
                0,
                0,
                "bc1p5cyxnuxmeuwuvkwfem96lqzszd02n6xdcjrs20cac6yqjjwudpxqkedrcr",
            ),
            (
                0,
                1,
                "bc1p4qhjn9zdvkux4e44uhx8tc55attvtyu358kutcqkudyccelu0was9fqzwh",
            ),
            (
                1,
                0,
                "bc1p3qkhfews2uk44qtvauqyr2ttdsw7svhkl9nkm9s9c3x4ax5h60wqwruhk7",
            ),
        ] {
            assert_eq!(first(TAPROOT, chain, number, Script::Taproot), wanted);
        }
    }

    /// The public key of the private key 1, whose addresses are known everywhere.
    #[test]
    fn older_addresses() {
        let one = ProjectivePoint::GENERATOR;
        for (script, wanted) in [
            (Script::Legacy, "1BgGZ9tcN4rm9KBzDn7KprQz87SZ26SAMH"),
            (Script::Nested, "3JvL6Ymt8MVWiCNHC7oWU6nLeHNJKLZGLN"),
            (Script::Segwit, "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4"),
        ] {
            assert_eq!(address(&one, script).unwrap(), wanted);
        }
    }

    #[test]
    fn keys_that_do_not_work() {
        let problem = |text: &str| Key::parse(text).err().unwrap();
        for text in [
            "",
            "zpub",
            "0OIl",
            &ZPUB[1..],
            &ZPUB[..110],
            &"z".repeat(500),
        ] {
            assert!(problem(text).contains("not a complete"), "{text}");
        }
        assert!(problem(&ZPUB.replace("Ys", "Yt")).contains("not a complete"));
        // From BIP 32.
        let private = "xprv9s21ZrQH143K3QTDL4LXw2F7HEK3wJUD2nW2nRk4stbPy6cq3jPPqjiChkVvvNKmPGJxWUtg6LnF5kejMRNNU3TGtRBeJgk33yuGBxrMPHi";
        assert!(problem(private).contains("PRIVATE"));
        let test_network = "tpubD6NzVbkrYhZ4XgiXtGrdW5XDAPFCL9h7we1vwNCpn8tGbBcgfVYjXyhWo4E1xkh56hjod1RhGjxbaTLV3X4FyWuejifB9jusQ46QzG87VKp";
        assert!(problem(test_network).contains("Only xpub"));
    }
}
