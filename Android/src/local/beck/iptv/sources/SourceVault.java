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
import java.util.UUID;
import javax.crypto.*;
import javax.crypto.spec.GCMParameterSpec;
import javax.crypto.spec.SecretKeySpec;
import org.json.JSONArray;
import org.json.JSONObject;

// Only the random reference enters the subscription record. Bind each ciphertext to its reference.
final class SourceVault {
    private static final String ALIAS = "iptv.live.sources";
    private final SharedPreferences store;
    private final java.util.concurrent.atomic.AtomicLong hintGeneration = new java.util.concurrent.atomic.AtomicLong();

    SourceVault(Context context) {
        store = context.getSharedPreferences(ALIAS, Context.MODE_PRIVATE);
    }

    private static final String LEGACY_KEY = "_legacy_aes_key_v1";

    private synchronized SecretKey key(boolean create) throws Exception {
        if (Build.VERSION.SDK_INT >= 23) {
            KeyStore keys = KeyStore.getInstance("AndroidKeyStore");
            keys.load(null);
            SecretKey key = (SecretKey) keys.getKey(ALIAS, null);
            if (key != null) return key;
            if (!create) throw new IllegalStateException("missingKey");
            KeyGenerator generator = KeyGenerator.getInstance("AES", "AndroidKeyStore");
            generator.init(new KeyGenParameterSpec.Builder(ALIAS,
                    KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).build());
            return generator.generateKey();
        }
        String encoded = store.getString(LEGACY_KEY, null);
        if (encoded != null) return new SecretKeySpec(Base64.decode(encoded, Base64.NO_WRAP), "AES");
        if (!create) throw new IllegalStateException("missingKey");
        byte[] raw = new byte[32];
        new SecureRandom().nextBytes(raw);
        if (!store.edit().putString(LEGACY_KEY, Base64.encodeToString(raw, Base64.NO_WRAP)).commit()) {
            throw new IllegalStateException("storage");
        }
        return new SecretKeySpec(raw, "AES");
    }

    String insert(JSONObject value) throws Exception {
        String ref = UUID.randomUUID().toString();
        write(ref, value);
        return ref;
    }

    private void write(String ref, JSONObject value) throws Exception {
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.ENCRYPT_MODE, key(true));
        cipher.updateAAD(ref.getBytes(StandardCharsets.UTF_8));
        byte[] data = cipher.doFinal(value.toString().getBytes(StandardCharsets.UTF_8));
        String sealed = Base64.encodeToString(cipher.getIV(), Base64.NO_WRAP) + "." +
                Base64.encodeToString(data, Base64.NO_WRAP);
        if (!store.edit().putString(ref, sealed).commit()) throw new IllegalStateException("storage");
    }

    void replaceHints(JSONObject links) {
        if (links == null) return;
        int slot = links.optInt("slot");
        try {
            JSONArray addresses = links.getJSONArray("addresses");
            if (store.contains(guideHintRef(slot))) {
                try {
                    if (guideHints(slot).toString().equals(addresses.toString())) return;
                } catch (Exception unreadable) { /* Replace an unreadable cache entry. */ }
            }
            write(guideHintRef(slot), links);
            hintGeneration.incrementAndGet();
        } catch (Exception unavailable) {
            // A failed write must not make an earlier source's URLs current.
            clearHints(slot);
        }
    }

    boolean hasGuideHints(int slot) {
        if (!store.contains(guideHintRef(slot))) return false;
        try {
            guideHints(slot);
            return true;
        } catch (Exception unreadable) {
            return false;
        }
    }

    JSONArray guideHints(int slot) throws Exception {
        return read(guideHintRef(slot)).getJSONArray("addresses");
    }

    void clearHints(int slot) {
        if (store.contains(guideHintRef(slot))) {
            remove(guideHintRef(slot));
            hintGeneration.incrementAndGet();
        }
    }

    long hintGeneration() { return hintGeneration.get(); }

    private static String guideHintRef(int slot) {
        return "guideHints." + slot;
    }

    JSONObject read(String ref) throws Exception {
        String sealed = store.getString(ref, "");
        int dot = sealed.indexOf('.');
        if (dot < 1) throw new IllegalStateException("missingCredential");
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.DECRYPT_MODE, key(false),
                new GCMParameterSpec(128, Base64.decode(sealed.substring(0, dot), Base64.NO_WRAP)));
        cipher.updateAAD(ref.getBytes(StandardCharsets.UTF_8));
        byte[] data = cipher.doFinal(Base64.decode(sealed.substring(dot + 1), Base64.NO_WRAP));
        return new JSONObject(new String(data, StandardCharsets.UTF_8));
    }

    void remove(String ref) { store.edit().remove(ref).apply(); }
}
