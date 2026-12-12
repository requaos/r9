//! The Kotlin platform-callback host.
//!
//! Rust never calls Android framework APIs directly for storage, clipboard,
//! Keystore, or audio.  Every one of those crosses back through a cached
//! `GlobalRef` to `io.r9.term.AndroidPlatformHost`.

use std::os::fd::OwnedFd;
use std::sync::Arc;

use jni::objects::{
    GlobalRef, JByteArray, JLongArray, JObject, JObjectArray, JString, JValue, JValueOwned,
};
use jni::{AttachGuard, JavaVM};

use r9term_vfs::devs::{PlatformHost, SafEntryMeta, SensorSnapshot};

use crate::saf_fd::adopt_detached_fd;

/// One JVM callback bridge.
pub struct AndroidHost {
    vm: JavaVM,
    callbacks: Arc<GlobalRef>,
}

impl AndroidHost {
    /// Wrap the application's `HostCallbacks` implementation.
    pub fn new(vm: JavaVM, callbacks: GlobalRef) -> Self {
        Self { vm, callbacks: Arc::new(callbacks) }
    }

    /// The cached callback object.
    pub fn callbacks(&self) -> &GlobalRef {
        &self.callbacks
    }

    /// The process Java VM for `nativeInit` and later upcalls.
    pub fn vm(&self) -> &JavaVM {
        &self.vm
    }

    /// Deliver a session lifecycle event to the Kotlin service.
    pub fn notify(&self, kind: i32, detail: &str) {
        let Ok(mut env) = self.attach() else { return };
        let Ok(detail) = self.string(&mut env, detail) else { return };
        let _ = env.call_method(
            &*self.callbacks,
            "onSessionEvent",
            "(ILjava/lang/String;)V",
            &[JValue::Int(kind), JValue::from(&detail)],
        );
    }

    fn attach(&self) -> Result<AttachGuard<'_>, &'static str> {
        self.vm.attach_current_thread().map_err(|_| "JNI attach failed")
    }

    fn call_object<'a>(
        &self,
        env: &mut jni::JNIEnv<'a>,
        name: &str,
        signature: &str,
        args: &[JValue<'_, '_>],
    ) -> Result<JObject<'a>, &'static str> {
        let value = env
            .call_method(&*self.callbacks, name, signature, args)
            .map_err(|_| "JNI callback failed")?;
        match value {
            JValueOwned::Object(obj) if !obj.is_null() => Ok(obj),
            _ => Err("JNI callback returned null"),
        }
    }

    fn string<'a>(
        &self,
        env: &mut jni::JNIEnv<'a>,
        value: &str,
    ) -> Result<JString<'a>, &'static str> {
        env.new_string(value).map_err(|_| "JNI string allocation failed")
    }

    fn bytes<'a>(
        &self,
        env: &mut jni::JNIEnv<'a>,
        value: &[u8],
    ) -> Result<JByteArray<'a>, &'static str> {
        env.byte_array_from_slice(value).map_err(|_| "JNI byte array allocation failed")
    }

    fn callback_bytes(
        &self,
        env: &mut jni::JNIEnv<'_>,
        name: &str,
        signature: &str,
        args: &[JValue<'_, '_>],
    ) -> Result<Vec<u8>, &'static str> {
        let object = self.call_object(env, name, signature, args)?;
        env.convert_byte_array(JByteArray::from(object)).map_err(|_| "JNI byte array read failed")
    }

    /// Seal a domain X25519 private key through Android Keystore.
    pub fn keystore_seal(&self, domain: &str, key: &[u8]) -> Result<Vec<u8>, &'static str> {
        let mut env = self.attach()?;
        let domain = self.string(&mut env, domain)?;
        let key = self.bytes(&mut env, key)?;
        self.callback_bytes(
            &mut env,
            "keystoreSeal",
            "(Ljava/lang/String;[B)[B",
            &[JValue::from(&domain), JValue::from(&key)],
        )
    }

    /// Unwrap a Keystore-sealed domain key.
    pub fn keystore_unseal(
        &self,
        domain: &str,
        iv: &[u8],
        ciphertext: &[u8],
    ) -> Result<Vec<u8>, &'static str> {
        let mut env = self.attach()?;
        let domain = self.string(&mut env, domain)?;
        let iv = self.bytes(&mut env, iv)?;
        let ciphertext = self.bytes(&mut env, ciphertext)?;
        self.callback_bytes(
            &mut env,
            "keystoreUnseal",
            "(Ljava/lang/String;[B[B)[B",
            &[JValue::from(&domain), JValue::from(&iv), JValue::from(&ciphertext)],
        )
    }

    /// Sign a challenge with a hardware-backed Ed25519 key.
    pub fn keystore_sign(&self, domain: &str, message: &[u8]) -> Result<Vec<u8>, &'static str> {
        let mut env = self.attach()?;
        let domain = self.string(&mut env, domain)?;
        let message = self.bytes(&mut env, message)?;
        self.callback_bytes(
            &mut env,
            "keystoreSign",
            "(Ljava/lang/String;[B)[B",
            &[JValue::from(&domain), JValue::from(&message)],
        )
    }
}

impl PlatformHost for AndroidHost {
    fn get_clipboard(&self) -> Result<String, &'static str> {
        let mut env = self.attach()?;
        let object = self.call_object(&mut env, "clipboardGet", "()Ljava/lang/String;", &[])?;
        let string = JString::from(object);
        let value = env.get_string(&string).map_err(|_| "clipboard text read failed")?;
        Ok(value.to_string_lossy().into_owned())
    }

    fn set_clipboard(&self, text: &str) -> Result<(), &'static str> {
        let mut env = self.attach()?;
        let text = self.string(&mut env, text)?;
        env.call_method(
            &*self.callbacks,
            "clipboardSet",
            "(Ljava/lang/String;)V",
            &[JValue::from(&text)],
        )
        .map_err(|_| "clipboard write failed")?;
        Ok(())
    }

    fn stat_saf_path(&self, rel_path: &str) -> Result<SafEntryMeta, &'static str> {
        let mut env = self.attach()?;
        let path = self.string(&mut env, rel_path)?;
        let object = self.call_object(
            &mut env,
            "safStat",
            "(Ljava/lang/String;)[J",
            &[JValue::from(&path)],
        )?;
        let array = JLongArray::from(object);
        let mut values = [0i64; 4];
        env.get_long_array_region(&array, 0, &mut values)
            .map_err(|_| "SAF stat array read failed")?;
        Ok(SafEntryMeta {
            name: rel_path.rsplit('/').next().unwrap_or(rel_path).to_string(),
            is_dir: values[2] != 0,
            size: values[0].max(0) as u64,
            mtime_sec: values[1].max(0) as u32,
            qid_hash: values[3].max(0) as u64,
        })
    }

    fn list_saf_dir(&self, rel_path: &str) -> Result<Vec<SafEntryMeta>, &'static str> {
        let mut env = self.attach()?;
        let path = self.string(&mut env, rel_path)?;
        let object = self.call_object(
            &mut env,
            "safList",
            "(Ljava/lang/String;)[Ljava/lang/String;",
            &[JValue::from(&path)],
        )?;
        let array = JObjectArray::from(object);
        let len = env.get_array_length(&array).map_err(|_| "SAF list length failed")?;
        let mut entries = Vec::with_capacity(len.max(0) as usize);
        for index in 0..len {
            let element = env
                .get_object_array_element(&array, index)
                .map_err(|_| "SAF list element failed")?;
            let string = JString::from(element);
            let text = env.get_string(&string).map_err(|_| "SAF list string failed")?;
            let text = text.to_string_lossy();
            let mut fields = text.splitn(5, '\t');
            let is_dir = fields.next() == Some("1");
            let name = fields.next().ok_or("SAF list entry missing name")?;
            let size = fields.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            let mtime_sec = fields.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            let qid_hash = fields.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            entries.push(SafEntryMeta {
                name: name.to_string(),
                is_dir,
                size,
                mtime_sec,
                qid_hash,
            });
        }
        Ok(entries)
    }

    fn open_saf_fd(&self, rel_path: &str, mode: u8, create: bool) -> Result<OwnedFd, &'static str> {
        let mut env = self.attach()?;
        let path = self.string(&mut env, rel_path)?;
        let mode = match mode & 3 {
            0 => 0,
            1 => 1,
            2 => 2,
            _ => 0,
        };
        let value = env
            .call_method(
                &*self.callbacks,
                "safOpenFd",
                "(Ljava/lang/String;IZ)I",
                &[JValue::from(&path), JValue::Int(mode), JValue::Bool(create as u8)],
            )
            .map_err(|_| "SAF open failed")?;
        let fd = value.i().map_err(|_| "SAF open returned no descriptor")?;
        // SAFETY: Kotlin's `safOpenFd` calls `ParcelFileDescriptor.detachFd()`,
        // relinquishing JVM ownership before returning the integer.
        unsafe { adopt_detached_fd(fd) }
    }

    fn read_sensors(&self) -> SensorSnapshot {
        let Ok(mut env) = self.attach() else { return SensorSnapshot::default() };
        let Ok(object) = self.call_object(&mut env, "sensors", "()[J", &[]) else {
            return SensorSnapshot::default();
        };
        let array = JLongArray::from(object);
        let mut values = [0i64; 11];
        if env.get_long_array_region(&array, 0, &mut values).is_err() {
            return SensorSnapshot::default();
        }
        SensorSnapshot {
            timestamp_ns: values[0].max(0) as u64,
            lat_e7: values[1] as i32,
            lon_e7: values[2] as i32,
            accel_mg: [values[3] as i16, values[4] as i16, values[5] as i16],
            gyro_mdps: [values[6] as i16, values[7] as i16, values[8] as i16],
            battery_pct: values[9] as u8,
            charging: values[10] as u8,
        }
    }

    fn capture_jpeg(&self, lens: &str) -> Result<Vec<u8>, &'static str> {
        let mut env = self.attach()?;
        let lens = self.string(&mut env, lens)?;
        self.callback_bytes(
            &mut env,
            "captureJpeg",
            "(Ljava/lang/String;)[B",
            &[JValue::from(&lens)],
        )
    }

    fn scan_qr_once(&self) -> Result<String, &'static str> {
        let mut env = self.attach()?;
        let object = self.call_object(&mut env, "scanQrOnce", "()Ljava/lang/String;", &[])?;
        let string = JString::from(object);
        let value = env.get_string(&string).map_err(|_| "QR callback read failed")?;
        Ok(value.to_string_lossy().into_owned())
    }

    fn post_notification(&self, title: &str, body: &str) -> Result<(), &'static str> {
        let mut env = self.attach()?;
        let title = self.string(&mut env, title)?;
        let body = self.string(&mut env, body)?;
        env.call_method(
            &*self.callbacks,
            "postNotification",
            "(Ljava/lang/String;Ljava/lang/String;)V",
            &[JValue::from(&title), JValue::from(&body)],
        )
        .map_err(|_| "notification callback failed")?;
        Ok(())
    }

    fn launch_intent_uri(&self, uri_or_mime: &str) -> Result<(), &'static str> {
        let mut env = self.attach()?;
        let uri = self.string(&mut env, uri_or_mime)?;
        env.call_method(
            &*self.callbacks,
            "launchIntent",
            "(Ljava/lang/String;)V",
            &[JValue::from(&uri)],
        )
        .map_err(|_| "intent callback failed")?;
        Ok(())
    }

    fn write_audio(&self, pcm: &[u8]) -> Result<(), &'static str> {
        let mut env = self.attach()?;
        let pcm = self.bytes(&mut env, pcm)?;
        env.call_method(&*self.callbacks, "audioWrite", "([B)V", &[JValue::from(&pcm)])
            .map_err(|_| "audio callback failed")?;
        Ok(())
    }
}
