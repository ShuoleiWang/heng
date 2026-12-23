//! 包的归档格式：最普通的 ustar。内容相同则字节相同，所以校验和可以重现。
use crate::tr;
pub fn pack(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let mut o = vec![];
    for (name, data) in files {
        let mut h = [0u8; 512];
        let (prefix, base) = if name.len() <= 100 { ("", name.as_str()) } else { name.char_indices().filter(|c| c.1 == '/').map(|c| name.split_at(c.0)).map(|(a, b)| (a, &b[1..])).find(|(a, b)| a.len() <= 155 && b.len() <= 100).ok_or_else(|| tr!("the path is too long: {name}", "路径太长：{name}"))? };
        h[..base.len()].copy_from_slice(base.as_bytes());
        h[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
        for (at, s) in [(100, "0000644\0".to_string()), (108, "0000000\0".into()), (116, "0000000\0".into()), (124, format!("{:011o}\0", data.len())), (136, "00000000000\0".into()), (148, "        ".into()), (156, "0".into()), (257, "ustar\0".into()), (263, "00".into())] { h[at..at + s.len()].copy_from_slice(s.as_bytes()); }
        let sum: u32 = h.iter().map(|b| *b as u32).sum();
        h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        o.extend_from_slice(&h);
        o.extend_from_slice(data);
        o.resize(o.len().div_ceil(512) * 512, 0);
    }
    o.resize(o.len() + 1024, 0);
    Ok(o)
}
/// 只接受普通文件，拒绝会写到目录之外的路径
pub fn unpack(d: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let bad = || tr!("the archive is damaged", "归档文件已损坏");
    let mut v: Vec<(String, Vec<u8>)> = vec![];
    let mut p = 0;
    while p + 512 <= d.len() {
        let h = &d[p..p + 512];
        if h.iter().all(|b| *b == 0) { break; }
        let text = |a: usize, n: usize| { let s = &h[a..a + n]; String::from_utf8_lossy(&s[..s.iter().position(|b| *b == 0).unwrap_or(n)]).trim().to_string() };
        let size = usize::from_str_radix(&text(124, 12), 8).map_err(|_| bad())?;
        let (prefix, base) = (text(345, 155), text(0, 100));
        let name = if prefix.is_empty() { base } else { format!("{prefix}/{base}") };
        p += 512;
        let data = d.get(p..p.checked_add(size).ok_or_else(bad)?).ok_or_else(bad)?.to_vec();
        p += size.div_ceil(512) * 512;
        match h[156] {
            b'0' | 0 => {}
            b'5' => continue,
            _ => return Err(tr!("the archive contains something other than a plain file: {name}", "归档里有普通文件以外的内容：{name}")),
        }
        if name.starts_with('/') || name.contains('\\') || name.split('/').any(|s| s.is_empty() || s == ".." || s == ".") { return Err(tr!("the archive contains an unsafe path: {name}", "归档里有不安全的路径：{name}")); }
        if v.iter().any(|f| f.0 == name) { return Err(bad()); }
        v.push((name, data));
    }
    Ok(v)
}
#[test]
fn round_trip() {
    let long = format!("{}/{}.heng", "目录".repeat(20), "x".repeat(60));
    let f = vec![("heng.toml".to_string(), b"a".to_vec()), (long, vec![7; 1000]), ("src/空.heng".into(), vec![])];
    let a = pack(&f).unwrap();
    assert_eq!(unpack(&a).unwrap(), f);
    assert_eq!(a, pack(&f).unwrap());
    let mut evil = pack(&[("aa/x".into(), vec![1])]).unwrap();
    evil[..2].copy_from_slice(b"..");
    assert!(unpack(&evil).is_err());
}
