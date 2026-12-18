// serde_json の json! と同じ書き方で使える json!（exe を小さくするため・2026-12-13）。
// 元の json! は 1 項目ごとに「文字列にする・表に入れる・値に変える」処理を使った場所へ展開するので、
// 700 か所あまりで使うと本体が大きくなる。ここでは入れる・変えるを共通の関数 1 つずつに寄せる。
// 中身は serde_json 1.0.154 の macros.rs（MIT/Apache-2.0）を写して、呼ぶ先だけ差し替えたもの。
use serde_json::{Map, Value};

#[inline(never)]
pub fn ins_str(m: &mut Map<String, Value>, k: &str, v: Value) {
    m.insert(k.to_owned(), v);
}

#[inline(never)]
pub fn val_str(s: &str) -> Value {
    Value::String(s.to_owned())
}

#[inline(never)]
pub fn val_i64(n: i64) -> Value {
    Value::Number(n.into())
}

#[inline(never)]
pub fn val_u64(n: u64) -> Value {
    Value::Number(n.into())
}

#[inline(never)]
pub fn val_f64(n: f64) -> Value {
    serde_json::Number::from_f64(n).map(Value::Number).unwrap_or(Value::Null)
}

/// serde_json::to_value（汎用 Serializer の単相化肥大）を使わずに Value へ変換する
pub trait ToJsonVal {
    fn to_json_val(&self) -> Value;
}

impl ToJsonVal for Value {
    fn to_json_val(&self) -> Value { self.clone() }
}
impl ToJsonVal for Map<String, Value> {
    fn to_json_val(&self) -> Value { Value::Object(self.clone()) }
}
impl ToJsonVal for bool {
    fn to_json_val(&self) -> Value { Value::Bool(*self) }
}
impl ToJsonVal for str {
    fn to_json_val(&self) -> Value { val_str(self) }
}
impl ToJsonVal for String {
    fn to_json_val(&self) -> Value { val_str(self) }
}
impl ToJsonVal for std::borrow::Cow<'_, str> {
    fn to_json_val(&self) -> Value { val_str(self) }
}
impl ToJsonVal for i8 {
    fn to_json_val(&self) -> Value { val_i64(*self as i64) }
}
impl ToJsonVal for i16 {
    fn to_json_val(&self) -> Value { val_i64(*self as i64) }
}
impl ToJsonVal for i32 {
    fn to_json_val(&self) -> Value { val_i64(*self as i64) }
}
impl ToJsonVal for i64 {
    fn to_json_val(&self) -> Value { val_i64(*self) }
}
impl ToJsonVal for isize {
    fn to_json_val(&self) -> Value { val_i64(*self as i64) }
}
impl ToJsonVal for u8 {
    fn to_json_val(&self) -> Value { val_u64(*self as u64) }
}
impl ToJsonVal for u16 {
    fn to_json_val(&self) -> Value { val_u64(*self as u64) }
}
impl ToJsonVal for u32 {
    fn to_json_val(&self) -> Value { val_u64(*self as u64) }
}
impl ToJsonVal for u64 {
    fn to_json_val(&self) -> Value { val_u64(*self) }
}
impl ToJsonVal for usize {
    fn to_json_val(&self) -> Value { val_u64(*self as u64) }
}
impl ToJsonVal for f32 {
    fn to_json_val(&self) -> Value { val_f64(*self as f64) }
}
impl ToJsonVal for f64 {
    fn to_json_val(&self) -> Value { val_f64(*self) }
}
impl ToJsonVal for std::path::Path {
    fn to_json_val(&self) -> Value { val_str(&self.to_string_lossy()) }
}
impl ToJsonVal for std::path::PathBuf {
    fn to_json_val(&self) -> Value { val_str(&self.to_string_lossy()) }
}
impl<T: ToJsonVal + ?Sized> ToJsonVal for &T {
    fn to_json_val(&self) -> Value { (**self).to_json_val() }
}
impl<T: ToJsonVal> ToJsonVal for Option<T> {
    fn to_json_val(&self) -> Value {
        match self {
            Some(v) => v.to_json_val(),
            None => Value::Null,
        }
    }
}
impl<T: ToJsonVal> ToJsonVal for [T] {
    fn to_json_val(&self) -> Value {
        Value::Array(self.iter().map(ToJsonVal::to_json_val).collect())
    }
}
impl<T: ToJsonVal, const N: usize> ToJsonVal for [T; N] {
    fn to_json_val(&self) -> Value {
        self.as_slice().to_json_val()
    }
}
impl<T: ToJsonVal> ToJsonVal for Vec<T> {
    fn to_json_val(&self) -> Value {
        self.as_slice().to_json_val()
    }
}
impl<T: ToJsonVal> ToJsonVal for std::collections::BTreeMap<String, T> {
    fn to_json_val(&self) -> Value {
        let mut m = Map::new();
        for (k, v) in self {
            ins_str(&mut m, k, v.to_json_val());
        }
        Value::Object(m)
    }
}
impl<T: ToJsonVal> ToJsonVal for std::collections::HashMap<String, T> {
    fn to_json_val(&self) -> Value {
        let mut m = Map::new();
        for (k, v) in self {
            ins_str(&mut m, k, v.to_json_val());
        }
        Value::Object(m)
    }
}

macro_rules! json {
    ($($json:tt)+) => {
        jx!($($json)+)
    };
}

macro_rules! jx {
    //////////////////////////////////////////////////////////////////////////
    // TT muncher for parsing the inside of an array [...]. Produces a vec![...]
    // of the elements.
    //
    // Must be invoked as: json_internal!(@array [] $($tt)*)
    //////////////////////////////////////////////////////////////////////////

    // Done with trailing comma.
    (@array [$($elems:expr,)*]) => {
        vec![$($elems,)*]
    };

    // Done without trailing comma.
    (@array [$($elems:expr),*]) => {
        vec![$($elems),*]
    };

    // Next element is `null`.
    (@array [$($elems:expr,)*] null $($rest:tt)*) => {
        jx!(@array [$($elems,)* jx!(null)] $($rest)*)
    };

    // Next element is `true`.
    (@array [$($elems:expr,)*] true $($rest:tt)*) => {
        jx!(@array [$($elems,)* jx!(true)] $($rest)*)
    };

    // Next element is `false`.
    (@array [$($elems:expr,)*] false $($rest:tt)*) => {
        jx!(@array [$($elems,)* jx!(false)] $($rest)*)
    };

    // Next element is an array.
    (@array [$($elems:expr,)*] [$($array:tt)*] $($rest:tt)*) => {
        jx!(@array [$($elems,)* jx!([$($array)*])] $($rest)*)
    };

    // Next element is a map.
    (@array [$($elems:expr,)*] {$($map:tt)*} $($rest:tt)*) => {
        jx!(@array [$($elems,)* jx!({$($map)*})] $($rest)*)
    };

    // Next element is an expression followed by comma.
    (@array [$($elems:expr,)*] $next:expr, $($rest:tt)*) => {
        jx!(@array [$($elems,)* jx!($next),] $($rest)*)
    };

    // Last element is an expression with no trailing comma.
    (@array [$($elems:expr,)*] $last:expr) => {
        jx!(@array [$($elems,)* jx!($last)])
    };

    // Comma after the most recent element.
    (@array [$($elems:expr),*] , $($rest:tt)*) => {
        jx!(@array [$($elems,)*] $($rest)*)
    };

    // Unexpected token after most recent element.
    (@array [$($elems:expr),*] $unexpected:tt $($rest:tt)*) => {
        jx_unexpected!($unexpected)
    };

    //////////////////////////////////////////////////////////////////////////
    // TT muncher for parsing the inside of an object {...}. Each entry is
    // inserted into the given map variable.
    //
    // Must be invoked as: json_internal!(@object $map () ($($tt)*) ($($tt)*))
    //
    // We require two copies of the input tokens so that we can match on one
    // copy and trigger errors on the other copy.
    //////////////////////////////////////////////////////////////////////////

    // Done.
    (@object $object:ident () () ()) => {};

    // Insert the current entry followed by trailing comma.
    (@object $object:ident [$($key:tt)+] ($value:expr) , $($rest:tt)*) => {
        crate::jsonm::ins_str(&mut $object, ::std::convert::AsRef::<str>::as_ref(&($($key)+)), $value);
        jx!(@object $object () ($($rest)*) ($($rest)*));
    };

    // Current entry followed by unexpected token.
    (@object $object:ident [$($key:tt)+] ($value:expr) $unexpected:tt $($rest:tt)*) => {
        jx_unexpected!($unexpected);
    };

    // Insert the last entry without trailing comma.
    (@object $object:ident [$($key:tt)+] ($value:expr)) => {
        crate::jsonm::ins_str(&mut $object, ::std::convert::AsRef::<str>::as_ref(&($($key)+)), $value);
    };

    // Next value is `null`.
    (@object $object:ident ($($key:tt)+) (: null $($rest:tt)*) $copy:tt) => {
        jx!(@object $object [$($key)+] (jx!(null)) $($rest)*);
    };

    // Next value is `true`.
    (@object $object:ident ($($key:tt)+) (: true $($rest:tt)*) $copy:tt) => {
        jx!(@object $object [$($key)+] (jx!(true)) $($rest)*);
    };

    // Next value is `false`.
    (@object $object:ident ($($key:tt)+) (: false $($rest:tt)*) $copy:tt) => {
        jx!(@object $object [$($key)+] (jx!(false)) $($rest)*);
    };

    // Next value is an array.
    (@object $object:ident ($($key:tt)+) (: [$($array:tt)*] $($rest:tt)*) $copy:tt) => {
        jx!(@object $object [$($key)+] (jx!([$($array)*])) $($rest)*);
    };

    // Next value is a map.
    (@object $object:ident ($($key:tt)+) (: {$($map:tt)*} $($rest:tt)*) $copy:tt) => {
        jx!(@object $object [$($key)+] (jx!({$($map)*})) $($rest)*);
    };

    // Next value is an expression followed by comma.
    (@object $object:ident ($($key:tt)+) (: $value:expr , $($rest:tt)*) $copy:tt) => {
        jx!(@object $object [$($key)+] (jx!($value)) , $($rest)*);
    };

    // Last value is an expression with no trailing comma.
    (@object $object:ident ($($key:tt)+) (: $value:expr) $copy:tt) => {
        jx!(@object $object [$($key)+] (jx!($value)));
    };

    // Missing value for last entry. Trigger a reasonable error message.
    (@object $object:ident ($($key:tt)+) (:) $copy:tt) => {
        // "unexpected end of macro invocation"
        jx!();
    };

    // Missing colon and value for last entry. Trigger a reasonable error
    // message.
    (@object $object:ident ($($key:tt)+) () $copy:tt) => {
        // "unexpected end of macro invocation"
        jx!();
    };

    // Misplaced colon. Trigger a reasonable error message.
    (@object $object:ident () (: $($rest:tt)*) ($colon:tt $($copy:tt)*)) => {
        // Takes no arguments so "no rules expected the token `:`".
        jx_unexpected!($colon);
    };

    // Found a comma inside a key. Trigger a reasonable error message.
    (@object $object:ident ($($key:tt)*) (, $($rest:tt)*) ($comma:tt $($copy:tt)*)) => {
        // Takes no arguments so "no rules expected the token `,`".
        jx_unexpected!($comma);
    };

    // Key is fully parenthesized. This avoids clippy double_parens false
    // positives because the parenthesization may be necessary here.
    (@object $object:ident () (($key:expr) : $($rest:tt)*) $copy:tt) => {
        jx!(@object $object ($key) (: $($rest)*) (: $($rest)*));
    };

    // Refuse to absorb colon token into key expression.
    (@object $object:ident ($($key:tt)*) (: $($unexpected:tt)+) $copy:tt) => {
        jx_expect_expr_comma!($($unexpected)+);
    };

    // Munch a token into the current key.
    (@object $object:ident ($($key:tt)*) ($tt:tt $($rest:tt)*) $copy:tt) => {
        jx!(@object $object ($($key)* $tt) ($($rest)*) ($($rest)*));
    };

    //////////////////////////////////////////////////////////////////////////
    // The main implementation.
    //
    // Must be invoked as: json_internal!($($json)+)
    //////////////////////////////////////////////////////////////////////////

    (null) => {
        serde_json::Value::Null
    };

    (true) => {
        serde_json::Value::Bool(true)
    };

    (false) => {
        serde_json::Value::Bool(false)
    };

    ([]) => {
        serde_json::Value::Array(vec![])
    };

    ([ $($tt:tt)+ ]) => {
        serde_json::Value::Array(jx!(@array [] $($tt)+))
    };

    ({}) => {
        serde_json::Value::Object(serde_json::Map::new())
    };

    ({ $($tt:tt)+ }) => {
        serde_json::Value::Object({
            let mut object = serde_json::Map::new();
            jx!(@object object () ($($tt)+) ($($tt)+));
            object
        })
    };

    // Any Serialize type: numbers, strings, struct literals, variables etc.
    // Must be below every other rule.
    ($other:expr) => {
        crate::jsonm::ToJsonVal::to_json_val(&$other)
    };
}


#[allow(unused_macros)]
macro_rules! jx_unexpected {
    () => {};
}

#[allow(unused_macros)]
macro_rules! jx_expect_expr_comma {
    ($e:expr , $($tt:tt)*) => {};
}
