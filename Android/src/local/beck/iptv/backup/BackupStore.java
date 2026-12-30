package local.beck.iptv;

import android.util.AtomicFile;
import java.io.*;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import org.json.*;

// The core owns the document and restore transaction. Keep credentials local to the vault.
final class BackupStore {
    private static final int LIMIT = 16 * 1024 * 1024;
    private final AtomicFile file;
    private final Core core;
    private final SourceVault vault;

    BackupStore(File directory, Core core, SourceVault vault) {
        file = new AtomicFile(new File(directory, "configuration.iptvbackup"));
        this.core = core;
        this.vault = vault;
    }

    boolean exists() {
        return file.getBaseFile().exists() || new File(file.getBaseFile() + ".bak").exists();
    }

    private static byte[] digest(byte[] bytes) throws Exception {
        return MessageDigest.getInstance("SHA-256").digest(bytes);
    }

    void create(boolean compact) throws Exception {
        String document = core.request("kind", "createBackup", "created", Guides.now(), "compact", compact)
                .getString("backup_document");
        byte[] body = document.getBytes(StandardCharsets.UTF_8);
        if (body.length > LIMIT) throw new IllegalStateException("backupLimit");
        FileOutputStream out = file.startWrite();
        try {
            out.write(digest(body));
            out.write(body);
            file.finishWrite(out);
        } catch (Exception failure) {
            file.failWrite(out);
            throw failure;
        }
    }

    private String read() throws Exception {
        try (FileInputStream stream = file.openRead(); DataInputStream input = new DataInputStream(stream)) {
            long size = stream.getChannel().size();
            if (size > LIMIT + 32) throw new IllegalStateException("backupLimit");
            if (size <= 32) throw new IllegalStateException("invalidBackup");
            byte[] hash = new byte[32], body = new byte[(int)size - 32];
            input.readFully(hash);
            input.readFully(body);
            if (input.read() != -1 || !MessageDigest.isEqual(hash, digest(body)))
                throw new IllegalStateException("invalidBackup");
            return StandardCharsets.UTF_8.newDecoder().decode(ByteBuffer.wrap(body)).toString();
        } catch (EOFException | java.nio.charset.CharacterCodingException e) {
            throw new IllegalStateException("invalidBackup");
        }
    }

    JSONObject preview() throws Exception {
        String document = read();
        JSONArray missing = new JSONArray();
        for (int slot = 1; slot <= 2; slot++) {
            JSONObject source = core.request("kind", "subscription", "slot", slot).optJSONObject("subscription");
            if (source == null) continue;
            try { vault.read(source.getString("credential_ref")); }
            catch (IllegalStateException e) {
                if ("missingCredential".equals(e.getMessage()) || "missingKey".equals(e.getMessage()))
                    missing.put(slot);
                else throw new IllegalStateException("credentialUnavailable");
            } catch (Exception e) { throw new IllegalStateException("credentialUnavailable"); }
        }
        return core.request("kind", "previewBackup", "document", document, "missing", missing)
                .getJSONObject("backup_preview");
    }

    void cancel(long token) {
        core.request("kind", "cancelBackup", "token", token);
    }

    JSONObject restore(long token) {
        JSONObject result = core.request("kind", "restoreBackup", "token", token);
        JSONArray cleared = result.optJSONArray("cleared_slots");
        if (cleared != null) for (int i = 0; i < cleared.length(); i++) vault.clearHints(cleared.optInt(i));
        JSONArray retired = result.optJSONArray("retired_sources");
        if (retired != null) for (int i = 0; i < retired.length(); i++) vault.remove(retired.optString(i));
        return result;
    }
}
