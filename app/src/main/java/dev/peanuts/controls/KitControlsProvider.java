// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
package dev.peanuts.controls;

import android.app.ActivityManager;
import android.content.Context;
import android.content.SharedPreferences;
import android.os.Build;
import android.view.Display;
import android.view.WindowManager;

import java.io.File;
import java.io.FileWriter;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.util.Collections;
import java.util.Map;

import dev.peanuts.app.GpuHere;
import dev.peanuts.app.Native;
import dev.peanuts.app.Prefs;
import dev.peanuts.build.PnkNative;
import dev.peanuts.build.PnkStore;
import dev.peanuts.controls.KitControlsModel.DeviceFacts;
import dev.peanuts.controls.KitControlsModel.DeviceTier;
import dev.peanuts.controls.KitControlsModel.GpuBackend;

/**
 * Android {@link KitControlsRenderer.Provider} wired once from {@code NxApp.onCreate()}.
 * Loads kit controls from {@code profile.bin} v2 via {@code PnkNative.loadKitControls},
 * persists strictly user overrides per game in {@link SharedPreferences}, and pushes live
 * {@code DM_CTL} / {@code KIT_PARAM_*} updates to {@code ctl.txt}.
 */
public final class KitControlsProvider {
    private static final String PREF_NAME = "kit_controls_overrides";
    private static final String SIDECAR_JSON = "kit_controls.json";

    private KitControlsProvider() {}

    public static void install(Context appContext) {
        if (appContext == null) return;
        final Context app = appContext.getApplicationContext() != null ? appContext.getApplicationContext() : appContext;
        final KitControlsBackend.OverrideStore store = new PrefOverrideStore(app);
        final KitControlsBackend.LiveSink sink = new CtlFileSink(app);
        KitControlsRenderer.setProvider(titleId -> {
            if (titleId == null || titleId.isEmpty()) return null;
            KitControlsModel model = loadModel(app, titleId);
            if (model == null) return null;
            DeviceFacts facts = buildDeviceFacts(app, titleId);
            KitControlsBackend.EditCallback editCb = KitControlsBackend.bindModel(
                titleId,
                model,
                facts,
                store,
                sink,
                Collections.emptyMap(),
                Collections.emptyMap(),
                Collections.emptyMap()
            );
            if (editCb == null) return null;
            KitControlsRenderer.Callback cb = new KitControlsRenderer.Callback() {
                @Override public void onChanged(KitControlsModel.Control c, KitControlsModel.Value v) { editCb.onChanged(c, v); }
                @Override public void onReset(KitControlsModel.Control c) { editCb.onReset(c); }
                @Override public void onResetRecommended(int n) { editCb.onResetRecommended(n); }
            };
            return new KitControlsRenderer.Session(
                model,
                facts,
                Collections.emptyMap(),
                Collections.emptyMap(),
                Collections.emptyMap(),
                cb
            );
        });
    }

    private static KitControlsModel loadModel(Context app, String titleId) {
        File profileBin = PnkStore.profileBinOf(app, titleId);
        if (profileBin != null && profileBin.isFile()) {
            String json = PnkNative.loadKitControls(profileBin.getAbsolutePath());
            KitControlsModel model = KitControlsBackend.parseModelFromJson(json);
            if (model != null) return model;
        }
        File kitDir;
        try {
            kitDir = PnkStore.kitDir(app, titleId);
        } catch (IllegalArgumentException ignored) {
            return null;
        }
        if (kitDir != null) {
            File sidecar = new File(kitDir, SIDECAR_JSON);
            if (sidecar.isFile() && sidecar.length() <= 512 * 1024) {
                try {
                    byte[] raw = Files.readAllBytes(sidecar.toPath());
                    return KitControlsBackend.parseModelFromJson(new String(raw, StandardCharsets.UTF_8));
                } catch (IOException | RuntimeException ignored) {
                    return null;
                }
            }
        }
        return null;
    }

    private static DeviceFacts buildDeviceFacts(Context app, String titleId) {
        Map<String, String> facts = Prefs.driverFacts(app, Prefs.driverChoice(app, titleId));
        long vendor = parseU32(facts.get("gpu.vendor"));
        long device = parseU32(facts.get("gpu.device"));
        long driverId = GpuHere.driverId(app, titleId) & 0xFFFFFFFFL;
        long driverVer = parseU32(facts.get("driver.version"));
        long vkApi = parseU32(facts.get("vk.api"));
        int ramGb = readRamGb(app);
        int hz = readDisplayHz(app);
        int backend = classifyBackend(vendor, driverId);
        int tier = ramGb >= 10 ? DeviceTier.HIGH_END.code
            : ramGb >= 6 ? DeviceTier.MID_RANGE.code
            : DeviceTier.LOW_MEM.code;
        return new DeviceFacts(
            backend,
            tier,
            false,
            vendor,
            device,
            driverId,
            driverVer,
            vkApi,
            ramGb,
            hz,
            Build.VERSION.SDK_INT,
            0
        );
    }

    private static int classifyBackend(long vendor, long driverId) {
        if (driverId == 18) return GpuBackend.TURNIP_ADRENO.code;
        if (driverId == 8 || vendor == 0x5143L) return GpuBackend.QUALCOMM_STOCK.code;
        if (driverId == 20) return GpuBackend.MALI_PANVK.code;
        if (driverId == 9 || vendor == 0x13b5L) return GpuBackend.MALI_STOCK.code;
        if (driverId == 3 || vendor == 0x144dL) return GpuBackend.XCLIPSE_RADV.code;
        if (driverId == 7 || vendor == 0x1010L) return GpuBackend.POWERVR.code;
        return GpuBackend.GENERIC_FALLBACK.code;
    }

    private static int readRamGb(Context app) {
        try {
            ActivityManager am = (ActivityManager) app.getSystemService(Context.ACTIVITY_SERVICE);
            if (am == null) return 0;
            ActivityManager.MemoryInfo mi = new ActivityManager.MemoryInfo();
            am.getMemoryInfo(mi);
            return (int) (mi.totalMem / (1024L * 1024L * 1024L));
        } catch (RuntimeException ignored) {
            return 0;
        }
    }

    @SuppressWarnings("deprecation")
    private static int readDisplayHz(Context app) {
        try {
            WindowManager wm = (WindowManager) app.getSystemService(Context.WINDOW_SERVICE);
            if (wm == null) return 0;
            Display d = wm.getDefaultDisplay();
            return d == null ? 0 : Math.round(d.getRefreshRate());
        } catch (RuntimeException ignored) {
            return 0;
        }
    }

    private static long parseU32(String raw) {
        if (raw == null) return 0;
        String s = raw.trim();
        if (s.isEmpty()) return 0;
        try {
            if (s.startsWith("0x") || s.startsWith("0X")) {
                return Long.parseLong(s.substring(2), 16) & 0xFFFFFFFFL;
            }
            return Long.parseLong(s, 10) & 0xFFFFFFFFL;
        } catch (NumberFormatException ignored) {
            return 0;
        }
    }

    private static final class PrefOverrideStore implements KitControlsBackend.OverrideStore {
        private final SharedPreferences prefs;

        PrefOverrideStore(Context app) {
            this.prefs = app.getSharedPreferences(PREF_NAME, Context.MODE_PRIVATE);
        }

        @Override public String load(String titleId) {
            return prefs.getString(titleId, null);
        }

        @Override public void save(String titleId, String overridesJson) {
            prefs.edit().putString(titleId, overridesJson).apply();
        }

        @Override public void clear(String titleId) {
            prefs.edit().remove(titleId).apply();
        }
    }

    private static final class CtlFileSink implements KitControlsBackend.LiveSink {
        private final Context app;

        CtlFileSink(Context app) {
            this.app = app;
        }

        @Override public void send(String titleId, String line) {
            File ext = app.getExternalFilesDir(null);
            if (ext == null || line == null || line.isEmpty()) return;
            try (FileWriter w = new FileWriter(new File(ext, "ctl.txt"), true)) {
                w.write(line + "\n");
            } catch (IOException e) {
                Native.note("[RED] kit controls: could not send live update (" + e.getMessage() + ")");
            }
        }
    }
}
