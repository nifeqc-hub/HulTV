package local.beck.iptv;

import android.content.Context;
import android.content.SharedPreferences;
import android.os.Build;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;
import java.nio.charset.StandardCharsets;
import java.security.KeyStore;
import java.security.SecureRandom;
import java.util.Arrays;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;
import javax.crypto.spec.SecretKeySpec;
import org.json.JSONArray;
import org.json.JSONObject;
import static local.beck.iptv.Core.fields;

/**
 * Encrypted local store for cloud translation credentials and non-secret usage counters.
 * Uses AndroidKeyStore (AES-256-GCM) on API 23+ and a locally generated AES key on API 21-22.
 */
final class TranslationVault {
    private static final String ALIAS = "iptv.translation.v1";
    private static final String LEGACY_KEY = "_legacy_aes_key_v1";
    private static final int GCM_IV_BYTES = 12;
    private static final int GCM_TAG_BITS = 128;

    final Context context;
    final Core core;
    final SharedPreferences prefs;

    TranslationVault(Context context, Core core) {
        this.context = context.getApplicationContext();
        this.core = core;
        this.prefs = this.context.getSharedPreferences(ALIAS, Context.MODE_PRIVATE);
    }

    private synchronized SecretKey key(boolean create) throws Exception {
        if (Build.VERSION.SDK_INT >= 23) {
            KeyStore store = KeyStore.getInstance("AndroidKeyStore");
            store.load(null);
            if (store.containsAlias(ALIAS)) {
                return (SecretKey) store.getKey(ALIAS, null);
            }
            if (!create) {
                throw new IllegalStateException();
            }
            KeyGenerator generator = KeyGenerator.getInstance("AES", "AndroidKeyStore");
            KeyGenParameterSpec spec = new KeyGenParameterSpec.Builder(
                    ALIAS,
                    KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT
            )
                    .setKeySize(256)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .build();
            generator.init(spec);
            return generator.generateKey();
        }

        String encoded = prefs.getString(LEGACY_KEY, null);
        if (encoded != null) {
            return new SecretKeySpec(Base64.decode(encoded, Base64.NO_WRAP), "AES");
        }
        if (!create) {
            throw new IllegalStateException();
        }

        byte[] raw = new byte[32];
        new SecureRandom().nextBytes(raw);
        if (!prefs.edit().putString(LEGACY_KEY, Base64.encodeToString(raw, Base64.NO_WRAP)).commit()) {
            throw new IllegalStateException();
        }
        return new SecretKeySpec(raw, "AES");
    }

    String read() {
        String encoded = prefs.getString("vault", "");
        if (encoded.isEmpty()) {
            return "{}";
        }
        try {
            byte[] data = Base64.decode(encoded, Base64.NO_WRAP);
            Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
            GCMParameterSpec spec = new GCMParameterSpec(GCM_TAG_BITS, data, 0, GCM_IV_BYTES);
            cipher.init(Cipher.DECRYPT_MODE, key(false), spec);
            byte[] plain = cipher.doFinal(data, GCM_IV_BYTES, data.length - GCM_IV_BYTES);
            return new String(plain, StandardCharsets.UTF_8);
        } catch (Exception e) {
            throw new IllegalStateException("invalidTranslation");
        }
    }

    void write(String value) throws Exception {
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.ENCRYPT_MODE, key(true));
        byte[] iv = cipher.getIV();
        byte[] ciphertext = cipher.doFinal(value.getBytes(StandardCharsets.UTF_8));
        if (iv.length != GCM_IV_BYTES) {
            throw new IllegalStateException();
        }
        byte[] sealed = Arrays.copyOf(iv, GCM_IV_BYTES + ciphertext.length);
        System.arraycopy(ciphertext, 0, sealed, GCM_IV_BYTES, ciphertext.length);
        if (!prefs.edit().putString("vault", Base64.encodeToString(sealed, Base64.NO_WRAP)).commit()) {
            throw new IllegalStateException();
        }
    }

    JSONObject call(String op, String choice, Object... args) {
        JSONObject input = fields(args);
        try {
            input.put("action", "cloud")
                    .put("op", op)
                    .put("choice", choice);
        } catch (Exception bad) {
            throw new IllegalStateException();
        }
        return core.request("kind", "translation", "input", input);
    }

    String meter() {
        return prefs.getString("meter", "");
    }

    JSONObject reserve(String vault, String choice, String text, String source, String target) throws Exception {
        return reserve(vault, choice, text, source, target, null);
    }

    JSONObject reserve(
            String vault,
            String choice,
            String text,
            String source,
            String target,
            JSONArray context
    ) throws Exception {
        synchronized (TranslationVault.class) {
            JSONObject out = (context != null && context.length() > 0)
                    ? call("prepare", choice,
                            "vault", vault, "meter", meter(),
                            "text", text, "source", source, "target", target,
                            "context", context)
                    : call("prepare", choice,
                            "vault", vault, "meter", meter(),
                            "text", text, "source", source, "target", target);
            if (!prefs.edit().putString("meter", out.getString("service_meter")).commit()) {
                throw new IllegalStateException();
            }
            return out;
        }
    }
}
