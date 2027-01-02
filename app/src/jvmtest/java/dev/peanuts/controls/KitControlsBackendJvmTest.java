// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
package dev.peanuts.controls;

import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

import dev.peanuts.controls.KitControlsModel.Control;
import dev.peanuts.controls.KitControlsModel.DeviceFacts;
import dev.peanuts.controls.KitControlsModel.GpuBackend;
import dev.peanuts.controls.KitControlsModel.ResolvedState;
import dev.peanuts.controls.KitControlsModel.Value;

/** JVM unit test for {@link KitControlsBackend}. */
public final class KitControlsBackendJvmTest {
    public static void main(String[] args) {
        String sampleJson = "{"
            + "\"ok\":true,\"format\":\"v2\",\"trust_tier\":2,"
            + "\"controls\":["
            + "{\"id\":\"foliage\",\"kind\":\"toggle\",\"label\":\"Foliage\",\"group\":\"performance\","
            + "\"apply\":\"live\",\"default\":true,\"bind\":{\"kind\":\"live_key\",\"key\":\"DM_VK_VEGETATION\"}},"
            + "{\"id\":\"bias\",\"kind\":\"slider\",\"label\":\"Bias\",\"group\":\"picture\",\"apply\":\"live\","
            + "\"value_type\":\"float\",\"min\":0.0,\"max\":4.0,\"step\":0.5,\"default\":1.0,"
            + "\"bind\":{\"kind\":\"kit_param\",\"slot\":0,\"encoding\":\"f32\"}},"
            + "{\"id\":\"ao\",\"kind\":\"choice\",\"label\":\"AO\",\"group\":\"performance\",\"apply\":\"live\","
            + "\"default\":\"balanced\",\"options\":[{\"value\":\"off\",\"label\":\"Off\"},{\"value\":\"balanced\",\"label\":\"Balanced\"}],"
            + "\"bind\":{\"kind\":\"kit_param\",\"slot\":1,\"encoding\":\"enum_u32\",\"map\":{\"off\":0,\"balanced\":1}}},"
            + "{\"id\":\"fps\",\"kind\":\"choice\",\"label\":\"FPS\",\"group\":\"performance\",\"apply\":\"restart\","
            + "\"default\":\"30\",\"options\":[{\"value\":\"30\",\"label\":\"30\"},{\"value\":\"60\",\"label\":\"60\"}],"
            + "\"bind\":{\"kind\":\"policy\",\"field\":\"pacing.fps_limit\"}}"
            + "],"
            + "\"device_rules\":["
            + "{\"id\":\"a7xx\",\"when\":{\"backend\":\"turnip_adreno\",\"ram_gb_min\":8},"
            + "\"recommend_driver\":\"official_turnip\",\"set\":{\"ao\":\"off\"}}"
            + "]}";

        KitControlsModel model = KitControlsBackend.parseModelFromJson(sampleJson);
        check(model != null && model.controls().size() == 4, "parse controls");
        check(model.trustTier() == 2, "trust tier preserved");

        DeviceFacts facts = new DeviceFacts(
            GpuBackend.TURNIP_ADRENO.code, 2, false, 0x5143L, 0x43050a01L, 18L, 0L, 0L, 16, 120, 34, 0
        );
        Map<String, String> saved = new HashMap<>();
        List<String> sent = new ArrayList<>();
        KitControlsBackend.OverrideStore store = new KitControlsBackend.OverrideStore() {
            @Override public String load(String titleId) { return saved.get(titleId); }
            @Override public void save(String titleId, String json) { saved.put(titleId, json); }
            @Override public void clear(String titleId) { saved.remove(titleId); }
        };
        KitControlsBackend.LiveSink sink = (tid, line) -> sent.add(line);

        KitControlsBackend.EditCallback cb = KitControlsBackend.bindModel(
            "0400486024DEC000", model, facts, store, sink,
            Collections.emptyMap(), Collections.emptyMap(), Collections.emptyMap()
        );
        check(cb != null, "callback created");

        ResolvedState initial = model.resolve(
            facts, Collections.emptyMap(), Collections.emptyMap(), Collections.emptyMap()
        );
        // Tier-2 kit must ignore recommend_driver even when rule matches.
        check(initial.recommendDriver == null, "tier 2 strips recommend_driver");
        // Computed device default must NOT be written into override store.
        check("off".equals(initial.get("ao").effectiveValue.asString()), "device rule applied");
        check(saved.isEmpty(), "defaults never persisted");

        Control foliage = initial.get("foliage").control;
        Control bias = initial.get("bias").control;
        Control ao = initial.get("ao").control;
        Control fps = initial.get("fps").control;

        check("env DM_VK_VEGETATION=0".equals(KitControlsBackend.formatLiveLine(foliage, Value.ofBool(false))), "live key format");
        check("env KIT_PARAM_0=f:2.5".equals(KitControlsBackend.formatLiveLine(bias, Value.ofFloat(2.5))), "f32 kit param");
        check("env KIT_PARAM_1=0".equals(KitControlsBackend.formatLiveLine(ao, Value.ofStr("off"))), "enum kit param");
        check(KitControlsBackend.formatLiveLine(fps, Value.ofStr("60")) == null, "restart control has no live line");

        model.setOverride("bias", Value.ofFloat(2.5));
        cb.onChanged(bias, Value.ofFloat(2.5));
        check(saved.containsKey("0400486024DEC000"), "override persisted");
        check(sent.contains("env KIT_PARAM_0=f:2.5"), "live line sent");

        model.resetControl("bias");
        cb.onReset(bias);
        check(!saved.containsKey("0400486024DEC000"), "override store cleared on reset");
        check("env KIT_PARAM_0=f:1.0".equals(sent.get(sent.size() - 1)), "reset pushed kit default");

        System.out.println("ok");
    }

    private static void check(boolean cond, String msg) {
        if (!cond) throw new AssertionError(msg);
    }
}
