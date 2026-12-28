//! Audited JNI entry points for `io.r9.term.NativeBridge`.
//!
//! The unsafe surface is deliberately tiny: direct-buffer reads, the
//! `ANativeWindow_fromSurface` acquire, and `OwnedFd` adoption.  Every site
//! carries a `// SAFETY:` proof and the crate denies undocumented blocks.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock};

use jni::JNIEnv;
use jni::objects::{JByteArray, JClass, JObject, JString};
use jni::sys::{jboolean, jint, jlong};

use r9term_draw::devdraw_srv::DevDrawServer;
use zeroize::Zeroizing;

use crate::android_host::AndroidHost;
use crate::enroll::{build_claim, generate_domain_keypair, preview_json, verify_bundle_json};
use crate::qr_decode::decode_luma_plane_r9qr;
use crate::session::{ConnectParams, SessionRuntime};
use crate::surface_vk::{NativeWindowHandle, WgpuPresenter};

static RUNTIME: OnceLock<Arc<SessionRuntime<AndroidHost>>> = OnceLock::new();
static PRESENTER: OnceLock<Mutex<WgpuPresenter>> = OnceLock::new();
static DRAW: OnceLock<Mutex<DevDrawServer>> = OnceLock::new();
static LAST_SCREEN: AtomicU32 = AtomicU32::new(0);
static PANIC_HOOK: Once = Once::new();

const EVENT_CONNECTED: i32 = 1;
const EVENT_DISCONNECTED: i32 = 2;
const EVENT_SURFACE: i32 = 3;

fn runtime() -> Option<&'static Arc<SessionRuntime<AndroidHost>>> {
    RUNTIME.get()
}

fn presenter() -> Option<&'static Mutex<WgpuPresenter>> {
    PRESENTER.get()
}

fn draw_server() -> Option<&'static Mutex<DevDrawServer>> {
    DRAW.get()
}

fn install_panic_hook() {
    PANIC_HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            eprintln!("r9term-android-ffi panic: {info}");
            previous(info);
        }));
    });
}

fn java_string<'local>(env: &mut JNIEnv<'local>, value: &JString<'local>) -> Option<String> {
    env.get_string(value).ok().map(Into::into)
}

fn java_bytes<'local>(env: &JNIEnv<'local>, value: &JByteArray<'local>) -> Option<Vec<u8>> {
    env.convert_byte_array(value).ok()
}

fn null_string<'local>() -> JString<'local> {
    JObject::null().into()
}

fn null_bytes<'local>() -> JByteArray<'local> {
    JObject::null().into()
}

fn byte_array<'local>(env: &JNIEnv<'local>, bytes: &[u8]) -> JByteArray<'local> {
    env.byte_array_from_slice(bytes).unwrap_or_else(|_| JObject::null().into())
}

fn initial_screen(width: u32, height: u32) -> Vec<u8> {
    let id = LAST_SCREEN.load(Ordering::Relaxed);
    if id != 0
        && let Some(server) = draw_server()
        && let Ok(server) = server.lock()
        && let Some(image) = server.image(id)
        && image.pixels.len() >= width as usize * height as usize * 4
    {
        return image.pixels[..width as usize * height as usize * 4].to_vec();
    }
    vec![0u8; width as usize * height as usize * 4]
}

/// Initialize the callback host, presenter, and draw server.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeInit<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    callbacks: JObject<'local>,
) -> jboolean {
    install_panic_hook();
    let Ok(vm) = env.get_java_vm() else { return 0 };
    let Ok(global) = env.new_global_ref(callbacks) else { return 0 };
    let host = AndroidHost::new(vm, global);
    if RUNTIME.set(Arc::new(SessionRuntime::new(host))).is_err() {
        return 0;
    }
    let _ = PRESENTER.set(Mutex::new(WgpuPresenter::new_headless()));
    let _ = DRAW.set(Mutex::new(DevDrawServer::new()));
    1
}

/// Decode the Camera2 `YUV_420_888` plane 0 directly in Rust.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeScanLumaQr<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    y_buffer: JObject<'local>,
    width: jint,
    height: jint,
    row_stride: jint,
) -> JString<'local> {
    let buffer = jni::objects::JByteBuffer::from(y_buffer);
    let Ok(ptr) = env.get_direct_buffer_address(&buffer) else { return null_string() };
    let Ok(capacity) = env.get_direct_buffer_capacity(&buffer) else {
        return null_string();
    };
    if ptr.is_null() || capacity == 0 {
        return null_string();
    }
    // SAFETY: `y_buffer` is the live direct ByteBuffer of ImageProxy plane 0;
    // the caller keeps the ImageProxy open across this synchronous call, and
    // `capacity` is the JVM-reported extent of that allocation.
    let plane = unsafe { std::slice::from_raw_parts(ptr, capacity) };
    let Some(uri) = decode_luma_plane_r9qr(
        plane,
        width.max(0) as usize,
        height.max(0) as usize,
        row_stride.max(0) as usize,
    ) else {
        return null_string();
    };
    env.new_string(uri).unwrap_or_else(|_| null_string())
}

/// Generate a fresh `private || public` X25519 identity (64 bytes) and remember
/// its public half for the matching canonical verification.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeGenerateDomainKey<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> JByteArray<'local> {
    let Ok(key) = generate_domain_keypair() else { return null_bytes() };
    let wire = key.to_wire();
    byte_array(&env, &*wire)
}

/// The JSON confirmation card for a scanned URI.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeEnrollmentPreview<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    uri: JString<'local>,
) -> JString<'local> {
    let Some(uri) = java_string(&mut env, &uri) else { return null_string() };
    let Ok(json) = preview_json(&uri) else { return null_string() };
    env.new_string(json).unwrap_or_else(|_| null_string())
}

/// Build the 80-byte canonical claim request for an online `R9QR\0` ticket.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeBuildClaim<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    uri: JString<'local>,
    phone_pub: JByteArray<'local>,
) -> JByteArray<'local> {
    let Some(uri) = java_string(&mut env, &uri) else { return null_bytes() };
    let Some(pub_bytes) = java_bytes(&env, &phone_pub) else { return null_bytes() };
    let Ok(public) = <[u8; 32]>::try_from(pub_bytes.as_slice()) else {
        return null_bytes();
    };
    let Ok((_endpoint, claim)) = build_claim(&uri, &public) else {
        return null_bytes();
    };
    byte_array(&env, &claim)
}

/// Verify a canonical `R9ENROL\0` bundle against the scanned `R9QR\0` anchor.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeVerifyBundle<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    uri: JString<'local>,
    bundle: JByteArray<'local>,
    current_epoch: jint,
) -> JString<'local> {
    let Some(uri) = java_string(&mut env, &uri) else { return null_string() };
    let Some(bundle) = java_bytes(&env, &bundle) else { return null_string() };
    let epoch = current_epoch.clamp(0, u16::MAX as jint) as u16;
    let Ok(json) = verify_bundle_json(&uri, &bundle, epoch) else {
        return null_string();
    };
    env.new_string(json).unwrap_or_else(|_| null_string())
}

/// Canonical offline verification requires the complete file bytes; Kotlin
/// reads the file once and passes it to `nativeVerifyBundle`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeVerifyOffline<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    _uri: JString<'local>,
    _current_epoch: jint,
) -> JString<'local> {
    null_string()
}

/// Seal a 32-byte domain key through the Android Keystore callback.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeKeystoreSeal<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    domain: JString<'local>,
    key: JByteArray<'local>,
) -> JByteArray<'local> {
    let Some(runtime) = runtime() else { return null_bytes() };
    let Some(domain) = java_string(&mut env, &domain) else { return null_bytes() };
    let Some(key) = java_bytes(&env, &key) else { return null_bytes() };
    match runtime.host().keystore_seal(&domain, &key) {
        Ok(sealed) => byte_array(&env, &sealed),
        Err(_) => null_bytes(),
    }
}

/// Unwrap a Keystore-sealed domain key.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeKeystoreUnseal<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    domain: JString<'local>,
    iv: JByteArray<'local>,
    ciphertext: JByteArray<'local>,
) -> JByteArray<'local> {
    let Some(runtime) = runtime() else { return null_bytes() };
    let Some(domain) = java_string(&mut env, &domain) else { return null_bytes() };
    let Some(iv) = java_bytes(&env, &iv) else { return null_bytes() };
    let Some(ciphertext) = java_bytes(&env, &ciphertext) else { return null_bytes() };
    match runtime.host().keystore_unseal(&domain, &iv, &ciphertext) {
        Ok(key) => byte_array(&env, &key),
        Err(_) => null_bytes(),
    }
}

/// Sign a challenge with a hardware-backed Ed25519 key.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeKeystoreSign<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    domain: JString<'local>,
    message: JByteArray<'local>,
) -> JByteArray<'local> {
    let Some(runtime) = runtime() else { return null_bytes() };
    let Some(domain) = java_string(&mut env, &domain) else { return null_bytes() };
    let Some(message) = java_bytes(&env, &message) else { return null_bytes() };
    match runtime.host().keystore_sign(&domain, &message) {
        Ok(signature) => byte_array(&env, &signature),
        Err(_) => null_bytes(),
    }
}

/// Verify a canonical enrolled profile.  Returns a positive id or a negative
/// code.  The pinned root is passed as `root_issuer[16] || root_ed25519_pub[32]`.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeConnect<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    endpoint: JString<'local>,
    domain: JString<'local>,
    uname: JString<'local>,
    private_key: JByteArray<'local>,
    user_cred: JByteArray<'local>,
    gateway_cred: JByteArray<'local>,
    root_kid: jint,
    root_pin: JByteArray<'local>,
    observed_epoch: jint,
    psk: JByteArray<'local>,
) -> jint {
    let Some(runtime) = runtime() else { return -1 };
    let (Some(endpoint), Some(domain), Some(uname)) = (
        java_string(&mut env, &endpoint),
        java_string(&mut env, &domain),
        java_string(&mut env, &uname),
    ) else {
        return -2;
    };
    let Some(mut private_key_bytes) = java_bytes(&env, &private_key) else { return -2 };
    let Ok(priv_key) = <[u8; 32]>::try_from(private_key_bytes.as_slice()) else {
        return -2;
    };
    // Wipe the JVM byte[] before constructing the zeroizing Rust copy.
    let zeros = [0i8; 32];
    let _ = env.set_byte_array_region(&private_key, 0, &zeros);
    private_key_bytes.fill(0);
    let Some(user_cred) = java_bytes(&env, &user_cred) else { return -3 };
    let Some(gateway_cred) = java_bytes(&env, &gateway_cred) else { return -3 };
    let Some(root_pin) = java_bytes(&env, &root_pin) else { return -3 };
    let Ok(root_pin) = <[u8; 48]>::try_from(root_pin.as_slice()) else {
        return -3;
    };
    let root_issuer: [u8; 16] = root_pin[..16].try_into().expect("checked length");
    let root_ed25519_pub: [u8; 32] = root_pin[16..].try_into().expect("checked length");
    let psk = if psk.as_raw().is_null() {
        [0u8; 32]
    } else {
        let Some(bytes) = java_bytes(&env, &psk) else { return -3 };
        let Ok(psk) = <[u8; 32]>::try_from(bytes.as_slice()) else { return -3 };
        psk
    };
    let params = ConnectParams {
        endpoint,
        domain,
        uname,
        private_key: Zeroizing::new(priv_key),
        user_cred,
        gateway_cred,
        root_kid: root_kid.clamp(0, u16::MAX as jint) as u16,
        root_issuer,
        root_ed25519_pub,
        observed_epoch: observed_epoch.clamp(0, u16::MAX as jint) as u16,
        psk: Zeroizing::new(psk),
        msize: 65_536,
    };
    match runtime.connect(params) {
        Ok(id) => {
            runtime.host().notify(EVENT_CONNECTED, &format!("session {id} connected"));
            id
        }
        Err(error) => {
            runtime.host().notify(EVENT_DISCONNECTED, &error.message);
            error.code
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeConnectProfile<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    endpoint: JString<'local>,
    domain: JString<'local>,
    uname: JString<'local>,
    profile: JString<'local>,
    rpc: JString<'local>,
) -> jint {
    let Some(runtime) = runtime() else { return -1 };
    let [Some(endpoint), Some(domain), Some(uname), Some(profile), Some(rpc)] =
        [endpoint, domain, uname, profile, rpc].map(|s| java_string(&mut env, &s))
    else {
        return -2;
    };
    match runtime.connect_profile(endpoint, domain, uname, &profile, &rpc) {
        Ok(id) => {
            runtime.host().notify(EVENT_CONNECTED, &format!("session {id} connected"));
            id
        }
        Err(error) => {
            runtime.host().notify(EVENT_DISCONNECTED, &error.message);
            error.code
        }
    }
}

/// Close one session.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeDisconnect<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    id: jint,
) -> jboolean {
    let Some(runtime) = runtime() else { return 0 };
    let removed = runtime.disconnect(id);
    runtime.host().notify(EVENT_DISCONNECTED, &format!("session {id} closed"));
    removed as jboolean
}

/// The last connect failure, for the Kotlin error card.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeLastError<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> JString<'local> {
    let Some(runtime) = runtime() else { return null_string() };
    env.new_string(runtime.last_error()).unwrap_or_else(|_| null_string())
}

/// The negotiated session summary.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeSessionInfo<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    id: jint,
) -> JString<'local> {
    let Some(runtime) = runtime() else { return null_string() };
    let Some(session) = runtime.session(id) else { return null_string() };
    env.new_string(session.info.to_json()).unwrap_or_else(|_| null_string())
}

/// Acquire `ANativeWindow` and bind the wgpu swapchain.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeOnSurfaceCreated<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    id: jint,
    surface: JObject<'local>,
    width: jint,
    height: jint,
    density_dpi: jint,
) -> jboolean {
    let Some(presenter) = presenter() else { return 0 };
    let Some(runtime) = runtime() else { return 0 };
    let w = width.max(1) as u32;
    let h = height.max(1) as u32;
    // SAFETY: `surface` is the live `android.view.Surface` passed by
    // `SurfaceHolder.Callback2`; `env` is the live JNIEnv of this call.  The
    // returned handle owns its own ANativeWindow reference.
    let Some(window) = (unsafe {
        NativeWindowHandle::from_surface(env.get_native_interface().cast(), surface.as_raw().cast())
    }) else {
        return 0;
    };
    let initial = initial_screen(w, h);
    let bound = presenter
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .bind_native_window(window, w, h, &initial)
        .is_ok();
    if let Some(session) = runtime.session(id) {
        session.resize(w as i32, h as i32, 0);
    }
    runtime.host().notify(EVENT_SURFACE, &format!("surface {w}x{h} dpi={density_dpi}"));
    bound as jboolean
}

/// Reconfigure after rotation or a split-screen resize.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeOnSurfaceChanged<'local>(
    env: JNIEnv<'local>,
    class: JClass<'local>,
    id: jint,
    surface: JObject<'local>,
    width: jint,
    height: jint,
    density_dpi: jint,
) -> jboolean {
    Java_io_r9_term_NativeBridge_nativeOnSurfaceCreated(
        env,
        class,
        id,
        surface,
        width,
        height,
        density_dpi,
    )
}

/// Release the swapchain but keep the software mirror streaming.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeOnSurfaceDestroyed<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    _id: jint,
) {
    if let Some(presenter) = presenter() {
        presenter.lock().unwrap_or_else(|e| e.into_inner()).unbind_native_window();
    }
}

/// One normalized touch/stylus/mouse step.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeSendMouseMotion<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    id: jint,
    tool: jint,
    action: jint,
    x: jint,
    y: jint,
    hw_buttons: jint,
    chord_mask: jint,
    pointer_count: jint,
    msec: jlong,
) -> jint {
    let Some(runtime) = runtime() else { return 0 };
    let Some(session) = runtime.session(id) else { return 0 };
    session.send_mouse_motion(
        tool,
        action,
        x,
        y,
        hw_buttons,
        chord_mask,
        pointer_count,
        msec as u32,
    ) as jint
}

/// One UTF-8 rune from the IME, hardware keyboard, or accessory bar.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeSendKeyRune<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    id: jint,
    rune: jint,
) -> jboolean {
    let Some(runtime) = runtime() else { return 0 };
    runtime.session(id).is_some_and(|session| session.send_key_rune(rune as u32)) as jboolean
}

/// Tap one or more accessory-bar pills.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeSendChordModifier<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    id: jint,
    mask: jint,
    msec: jlong,
) -> jint {
    let Some(runtime) = runtime() else { return 0 };
    let Some(session) = runtime.session(id) else { return 0 };
    session.send_chord_modifier(mask, msec as u32) as jint
}

/// Standalone wheel pulses.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeSendScroll<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    id: jint,
    x: jint,
    y: jint,
    ticks: jint,
    msec: jlong,
) -> jint {
    let Some(runtime) = runtime() else { return 0 };
    let Some(session) = runtime.session(id) else { return 0 };
    session.send_scroll(x, y, ticks, msec as u32) as jint
}

/// Toggle the latched `B1` selection.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeToggleB1Latch<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    id: jint,
    msec: jlong,
) -> jint {
    let Some(runtime) = runtime() else { return 0 };
    let Some(session) = runtime.session(id) else { return 0 };
    session.toggle_b1_latch(msec as u32) as jint
}

/// Apply one `/dev/draw` wire packet.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeDrawApply<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    id: jint,
    packet: JByteArray<'local>,
) -> jboolean {
    let Some(runtime) = runtime() else { return 0 };
    if runtime.session(id).is_none() {
        return 0;
    }
    let Some(packet) = java_bytes(&env, &packet) else { return 0 };
    let Some(server) = draw_server() else { return 0 };
    server.lock().unwrap_or_else(|e| e.into_inner()).apply(&packet).is_ok() as jboolean
}

/// Commit the dirty rectangles of one screen image to the presenter.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeDrawFlush<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    id: jint,
    screen_id: jint,
) -> jboolean {
    let Some(runtime) = runtime() else { return 0 };
    if runtime.session(id).is_none() {
        return 0;
    }
    let Some(server) = draw_server() else { return 0 };
    let Some(presenter) = presenter() else { return 0 };
    LAST_SCREEN.store(screen_id.max(0) as u32, Ordering::Relaxed);
    let mut server = server.lock().unwrap_or_else(|e| e.into_inner());
    let mut presenter = presenter.lock().unwrap_or_else(|e| e.into_inner());
    server.present_to(&mut *presenter, screen_id.max(0) as u32).is_ok() as jboolean
}

/// Queue S16LE stereo PCM for `AudioTrack`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeAudioWrite<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    id: jint,
    pcm: JByteArray<'local>,
) -> jboolean {
    let Some(runtime) = runtime() else { return 0 };
    let Some(session) = runtime.session(id) else { return 0 };
    let Some(pcm) = java_bytes(&env, &pcm) else { return 0 };
    session.write_audio(&pcm);
    1
}

/// Force a `/dev/snarf` round trip through `ClipboardManager`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_r9_term_NativeBridge_nativeSyncSnarf<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    id: jint,
) -> jboolean {
    let Some(runtime) = runtime() else { return 0 };
    runtime.session(id).is_some_and(|session| session.sync_snarf().is_ok()) as jboolean
}
