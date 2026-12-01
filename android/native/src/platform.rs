use anyhow::{Context, Result, bail};
use jni::objects::{GlobalRef, JByteArray, JClass, JObject, JValue};
use jni::sys::jbyteArray;
use jni::{JNIEnv, JavaVM};
use serde_json::{Value, json};
use std::sync::OnceLock;

static JAVA: OnceLock<(JavaVM, GlobalRef)> = OnceLock::new();

#[unsafe(no_mangle)]
extern "system" fn Java_com_imail_app_Engine_nativeRequest(
    env: JNIEnv<'_>,
    class: JClass<'_>,
    input: JByteArray<'_>,
) -> jbyteArray {
    let result = (|| -> Result<Value> {
        if JAVA.get().is_none() {
            let _ = JAVA.set((env.get_java_vm()?, env.new_global_ref(class)?));
        }
        let request = serde_json::from_slice(&env.convert_byte_array(input)?)?;
        super::app::request(request)
    })();
    let response = match result {
        Ok(data) => json!({"data": data}),
        Err(error) => json!({"error": format!("{error:#}")}),
    };
    env.byte_array_from_slice(response.to_string().as_bytes())
        .map(JByteArray::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

fn call(method: &str, input: &[u8], extra: Option<(&str, bool)>) -> Result<Vec<u8>> {
    let (vm, class) = JAVA.get().context("Android bridge is unavailable")?;
    let mut env = vm.attach_current_thread()?;
    let array = JObject::from(env.byte_array_from_slice(input)?);
    let class: &JClass<'_> = class.as_obj().into();
    let result = if let Some((id, encrypt)) = extra {
        let id = JObject::from(env.new_string(id)?);
        env.call_static_method(
            class,
            method,
            "(Ljava/lang/String;[BZ)[B",
            &[
                JValue::Object(&id),
                JValue::Object(&array),
                JValue::Bool(encrypt as u8),
            ],
        )
    } else {
        env.call_static_method(class, method, "([B)[B", &[JValue::Object(&array)])
    };
    if env.exception_check()? {
        env.exception_clear()?;
        bail!("Android platform call failed: {method}");
    }
    let object = result?.l()?;
    if object.is_null() {
        bail!("Android platform returned no data: {method}");
    }
    Ok(env.convert_byte_array(JByteArray::from(object))?)
}

pub fn vault(id: &str, bytes: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    call("vault", bytes, Some((id, encrypt)))
}

pub fn dispatch(data: Value) -> Result<()> {
    call("dispatch", data.to_string().as_bytes(), None)?;
    Ok(())
}

pub struct HttpBody;

impl HttpBody {
    pub fn request_bytes(
        method: &str,
        url: &url::Url,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        timeout: u32,
        limit: usize,
    ) -> Result<(u16, Vec<u8>)> {
        let request = json!({
            "method": method, "url": url.as_str(), "headers": headers, "timeout": timeout,
            "limit": limit, "body": body.map(String::from_utf8_lossy),
        });
        let bytes = call("http", request.to_string().as_bytes(), None)?;
        if bytes.len() < 2 {
            bail!("Incomplete HTTPS response");
        }
        Ok((
            u16::from_be_bytes([bytes[0], bytes[1]]),
            bytes[2..].to_vec(),
        ))
    }
}
