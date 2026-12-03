pub(super) fn number(label: &str) -> Option<u32> {
    match label {
        "ibm437" => Some(437),
        "ibm850" => Some(850),
        "shift_jis" => Some(932),
        "gbk" | "gb2312" => Some(936),
        "ks_c_5601-1987" => Some(949),
        "big5" => Some(950),
        "windows-1250" => Some(1250),
        "windows-1251" => Some(1251),
        "windows-1253" => Some(1253),
        "windows-1254" => Some(1254),
        "windows-1255" => Some(1255),
        "windows-1256" => Some(1256),
        "windows-1257" => Some(1257),
        "windows-1258" => Some(1258),
        "koi8-r" => Some(20866),
        "iso-8859-2" => Some(28592),
        "iso-8859-9" => Some(28599),
        "iso-8859-15" => Some(28605),
        "euc-kr" => Some(51949),
        "gb18030" => Some(54936),
        _ => None,
    }
}

#[allow(unsafe_code)]
pub(super) fn decode(number: u32, bytes: &[u8]) -> Option<String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        #[link_name = "MultiByteToWideChar"]
        fn multi_byte_to_wide_char(
            code_page: u32,
            flags: u32,
            input: *const u8,
            input_len: i32,
            output: *mut u16,
            output_len: i32,
        ) -> i32;
    }

    if bytes.is_empty() {
        return Some(String::new());
    }
    let length = i32::try_from(bytes.len()).ok()?;
    // SAFETY: The input slice is valid for length bytes. A null output with
    // zero capacity asks Windows for the required number of UTF-16 units.
    let required = unsafe {
        multi_byte_to_wide_char(number, 0, bytes.as_ptr(), length, std::ptr::null_mut(), 0)
    };
    if required <= 0 {
        return None;
    }
    let mut units = vec![0; required as usize];
    // SAFETY: The output buffer has required writable UTF-16 units and does not
    // overlap with the input slice.
    let converted = unsafe {
        multi_byte_to_wide_char(
            number,
            0,
            bytes.as_ptr(),
            length,
            units.as_mut_ptr(),
            required,
        )
    };
    (converted == required).then(|| String::from_utf16_lossy(&units))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_pages_decode_the_label_independently_of_locale() {
        assert_eq!(
            decode(
                number("windows-1254").unwrap(),
                b"\xddstanbul \xfd\xfe\xfdk"
            )
            .as_deref(),
            Some("İstanbul ışık")
        );
        assert_eq!(
            decode(number("shift_jis").unwrap(), b"\x93\xfa\x96\x7b\x8c\xea").as_deref(),
            Some("日本語")
        );
        assert_eq!(number("cp1254"), None);
        assert_eq!(number("windows-31j"), None);
    }
}
