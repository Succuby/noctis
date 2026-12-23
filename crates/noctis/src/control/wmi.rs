//! Asking Windows' management service (WMI) and calling its methods.

use windows::Win32::Foundation::E_FAIL;
use windows::Win32::System::Com::*;
use windows::Win32::System::Variant::*;
use windows::Win32::System::Wmi::*;
use windows::core::{BSTR, HSTRING, PCWSTR, Result, w};

pub const CIMV2: &str = r"ROOT\CIMV2";
pub const STORAGE: &str = r"ROOT\Microsoft\Windows\Storage";
pub const DEFENDER: &str = r"ROOT\Microsoft\Windows\Defender";

pub enum Arg<'a> {
    Bool(bool),
    Byte(u8),
    Number(i32),
    Texts(&'a [String]),
}

/// One namespace. The calling thread must have COM.
#[derive(Clone)]
pub struct Wmi(IWbemServices);

impl Wmi {
    pub fn open(namespace: &str) -> Result<Self> {
        // SAFETY: COM is initialised by the caller.
        unsafe {
            let l: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
            let none = BSTR::new();
            let s = l.ConnectServer(&BSTR::from(namespace), &none, &none, &none, 0, &none, None)?;
            // 10, 0: Windows sign-in, no separate authorization.
            CoSetProxyBlanket(&s, 10, 0, PCWSTR::null(), RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE, None, EOAC_NONE)?;
            Ok(Self(s))
        }
    }

    /// These properties of everything that fits, as text. Lists are joined with
    /// "; ", missing values are empty. `__PATH` names the object for `call`.
    pub fn query<const N: usize>(&self, from: &str, properties: [&str; N]) -> Result<Vec<[String; N]>> {
        let mut out = vec![];
        let query = BSTR::from(format!("SELECT * FROM {from}"));
        // SAFETY: every out value is a live local.
        unsafe {
            let all = self.0.ExecQuery(&BSTR::from("WQL"), &query, WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY, None)?;
            loop {
                let (mut one, mut n) = ([None], 0);
                all.Next(30_000, &mut one, &mut n).ok()?;
                let [Some(o)] = one else { break };
                out.push(properties.map(|p| {
                    let mut v = VARIANT::default();
                    match o.Get(&HSTRING::from(p), 0, &mut v, None, None) {
                        Ok(()) => text(&v),
                        Err(_) => String::new(),
                    }
                }));
            }
        }
        Ok(out)
    }

    /// Calls a method of an object (its `__PATH`) or of a class (its name).
    /// Returns the method's own result number, 0 when it has none.
    pub fn call(&self, path: &str, method: &str, args: &[(&str, Arg)]) -> Result<u32> {
        let class = path.rsplit_once(':').filter(|(a, _)| a.starts_with(r"\\")).map_or(path, |x| x.1);
        // The key may hold a colon itself, so look from the front as well.
        let class = match path.strip_prefix(r"\\").and_then(|p| p.split_once(':')) {
            Some((_, rest)) => rest,
            None => class,
        };
        let class = class.split(['.', '=']).next().unwrap_or(class);
        // SAFETY: as above.
        unsafe {
            let (mut object, mut input) = (None, None);
            self.0.GetObject(&BSTR::from(class), WBEM_GENERIC_FLAG_TYPE(0), None, Some(&mut object), None)?;
            object.ok_or(E_FAIL)?.GetMethod(&HSTRING::from(method), 0, &mut input, std::ptr::null_mut())?;
            let input = match input {
                Some(i) if !args.is_empty() => Some(i.SpawnInstance(0)?),
                _ => None,
            };
            if let Some(i) = &input {
                for (name, a) in args {
                    let v = match a {
                        Arg::Bool(b) => VARIANT::from(*b),
                        Arg::Byte(b) => VARIANT::from(*b),
                        Arg::Number(n) => VARIANT::from(*n),
                        Arg::Texts(t) => {
                            let t: Vec<HSTRING> = t.iter().map(HSTRING::from).collect();
                            let p: Vec<PCWSTR> = t.iter().map(|t| PCWSTR(t.as_ptr())).collect();
                            InitVariantFromStringArray(&p)?
                        }
                    };
                    i.Put(&HSTRING::from(*name), 0, &v, 0)?;
                }
            }
            let mut out = None;
            self.0.ExecMethod(&BSTR::from(path), &BSTR::from(method), WBEM_GENERIC_FLAG_TYPE(0), None, input.as_ref(), Some(&mut out), None)?;
            let mut v = VARIANT::default();
            Ok(match out {
                Some(o) if o.Get(w!("ReturnValue"), 0, &mut v, None, None).is_ok() => text(&v).parse::<i64>().unwrap_or(0) as u32,
                _ => 0,
            })
        }
    }

    pub fn delete(&self, path: &str) -> Result<()> {
        // SAFETY: plain call.
        unsafe { self.0.DeleteInstance(&BSTR::from(path), WBEM_GENERIC_FLAG_TYPE(0), None, None) }
    }
}

fn text(v: &VARIANT) -> String {
    // SAFETY: frees the string Windows made.
    unsafe {
        let Ok(p) = VariantToStringAlloc(v) else { return String::new() };
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        s.trim().to_owned()
    }
}
/// WMI's true comes as "true", "-1" or "1".
pub fn yes(s: &str) -> bool {
    s.eq_ignore_ascii_case("true") || s == "-1" || s == "1"
}
/// The parts of a list.
pub fn parts(s: &str) -> impl Iterator<Item = &str> {
    s.split(';').map(str::trim).filter(|p| !p.is_empty())
}
