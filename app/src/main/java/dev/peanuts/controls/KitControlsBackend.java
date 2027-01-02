// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
package dev.peanuts.controls;

import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;

import dev.peanuts.controls.KitControlsModel.ApplyMode;
import dev.peanuts.controls.KitControlsModel.Bind;
import dev.peanuts.controls.KitControlsModel.BindKind;
import dev.peanuts.controls.KitControlsModel.ChoiceOption;
import dev.peanuts.controls.KitControlsModel.Control;
import dev.peanuts.controls.KitControlsModel.DeviceFacts;
import dev.peanuts.controls.KitControlsModel.DeviceRule;
import dev.peanuts.controls.KitControlsModel.DeviceTier;
import dev.peanuts.controls.KitControlsModel.GpuBackend;
import dev.peanuts.controls.KitControlsModel.Group;
import dev.peanuts.controls.KitControlsModel.Kind;
import dev.peanuts.controls.KitControlsModel.KitParamEncoding;
import dev.peanuts.controls.KitControlsModel.PresetOption;
import dev.peanuts.controls.KitControlsModel.ResolvedControl;
import dev.peanuts.controls.KitControlsModel.ResolvedState;
import dev.peanuts.controls.KitControlsModel.RulePredicate;
import dev.peanuts.controls.KitControlsModel.SliderFormat;
import dev.peanuts.controls.KitControlsModel.Value;

/**
 * Pure-Java backend for declarative kit controls (zero Android imports, JVM-testable).
 * Parses validated JSON metadata from {@code PnkNative.loadKitControls}, enforces Tier-2
 * driver-recommendation gating, formats live {@code DM_CTL} / {@code KIT_PARAM_*} lines,
 * and persists strictly user-edited overrides.
 */
public final class KitControlsBackend {
    private KitControlsBackend() {}

    /** Stores strictly user-edited override JSON per game title ID (never computed defaults). */
    public interface OverrideStore {
        String load(String titleId);
        void save(String titleId, String overridesJson);
        void clear(String titleId);
    }

    /** Delivers one formatted {@code DM_CTL} line to the running game process. */
    public interface LiveSink {
        void send(String titleId, String line);
    }

    /**
     * Formats a single {@code DM_CTL} line matching {@code rt-config::live::apply_kv}.
     * Returns {@code null} for restart-only or non-live bindings.
     */
    public static String formatLiveLine(Control control, Value value) {
        if (control == null || value == null || control.bind == null) return null;
        if (control.apply == ApplyMode.RESTART) return null;
        Bind b = control.bind;
        if (b.kind == BindKind.LIVE_KEY) {
            if (b.target == null || b.target.isEmpty()) return null;
            return "env " + b.target + "=" + formatScalarForEnv(value);
        }
        if (b.kind == BindKind.KIT_PARAM) {
            String encoded = formatKitParamValue(b, value);
            if (encoded == null) return null;
            return "env KIT_PARAM_" + b.slot + "=" + encoded;
        }
        return null;
    }

    private static String formatScalarForEnv(Value value) {
        switch (value.type) {
            case BOOL:
                return value.asBool() ? "1" : "0";
            case INT:
                return Long.toString(value.asLong());
            case FLOAT: {
                double d = value.asDouble();
                return Double.isFinite(d) ? Double.toString(d) : "0";
            }
            case STR:
                return value.asString() == null ? "" : value.asString();
            default:
                return "";
        }
    }

    /** Matches {@code crates/rt-config/src/live.rs::parse_kit_param_kv}. */
    static String formatKitParamValue(Bind bind, Value value) {
        if (bind.slot < 0 || bind.slot >= KitControlsModel.KIT_PARAM_SLOTS || bind.encoding == null) {
            return null;
        }
        switch (bind.encoding) {
            case BOOL:
                return value.asBool() ? "1" : "0";
            case U32: {
                long raw = value.asLong();
                if (raw < 0 || raw > 0xFFFFFFFFL) return null;
                return Long.toString(raw);
            }
            case I32: {
                long raw = value.asLong();
                if (raw < Integer.MIN_VALUE || raw > Integer.MAX_VALUE) return null;
                return Long.toString(raw & 0xFFFFFFFFL);
            }
            case F32: {
                float f = (float) value.asDouble();
                if (!Float.isFinite(f)) return null;
                return "f:" + Float.toString(f);
            }
            case ENUM_U32: {
                if (bind.enumMap == null) return null;
                Long mapped = bind.enumMap.get(value.canonicalKey());
                if (mapped == null) mapped = bind.enumMap.get(value.asString());
                if (mapped == null || mapped < 0 || mapped > 0xFFFFFFFFL) return null;
                return Long.toString(mapped);
            }
            default:
                return null;
        }
    }

    /**
     * Parses validated {@code controls} and {@code device_rules} metadata from a JSON object
     * (either the {@code loadKitControls} envelope or a raw {@code kit_controls.json} object).
     * Returns {@code null} when no controls are declared.
     */
    public static KitControlsModel parseModelFromJson(String json) {
        if (json == null || json.trim().isEmpty()) return null;
        Object parsed = new JsonParser(json).parseValue();
        if (!(parsed instanceof Map<?, ?>)) return null;
        @SuppressWarnings("unchecked")
        Map<String, Object> root = (Map<String, Object>) parsed;
        if (Boolean.FALSE.equals(root.get("ok"))) return null;

        int trustTier = asInt(root.get("trust_tier"), 2);
        if (trustTier < 0 || trustTier > 2) trustTier = 2;

        Object controlsObj = root.get("controls");
        if (controlsObj == null && root.get("controls_payload") instanceof String) {
            String payload = (String) root.get("controls_payload");
            if (!payload.isEmpty() && !"null".equals(payload)) {
                controlsObj = new JsonParser(payload).parseValue();
            }
        }
        if (!(controlsObj instanceof List<?>)) return null;

        List<Control> controls = new ArrayList<>();
        for (Object item : (List<?>) controlsObj) {
            if (item instanceof Map<?, ?>) {
                @SuppressWarnings("unchecked")
                Control c = parseControl((Map<String, Object>) item);
                if (c != null) controls.add(c);
            }
        }
        if (controls.isEmpty()) return null;

        Object rulesObj = root.get("device_rules");
        if (rulesObj == null && root.get("device_rules_payload") instanceof String) {
            String payload = (String) root.get("device_rules_payload");
            if (!payload.isEmpty() && !"null".equals(payload)) {
                rulesObj = new JsonParser(payload).parseValue();
            }
        }
        List<DeviceRule> rules = new ArrayList<>();
        if (rulesObj instanceof List<?>) {
            for (Object item : (List<?>) rulesObj) {
                if (item instanceof Map<?, ?>) {
                    @SuppressWarnings("unchecked")
                    DeviceRule r = parseRule((Map<String, Object>) item, trustTier);
                    if (r != null) rules.add(r);
                }
            }
        }
        return new KitControlsModel(controls, rules, trustTier);
    }

    /** Receives live atomic updates and override persistence notifications (pure-Java twin of {@code KitControlsRenderer.Callback}). */
    public interface EditCallback {
        void onChanged(Control control, Value value);
        void onReset(Control control);
        void onResetRecommended(int clearedCount);
    }

    /**
     * Loads strictly user-edited overrides into {@code model} and returns a pure-Java callback
     * that persists edits via {@code store} and sends live atomic lines via {@code sink}.
     */
    public static EditCallback bindModel(
        String titleId,
        KitControlsModel model,
        DeviceFacts facts,
        OverrideStore store,
        LiveSink sink,
        Map<String, Value> globalDefaults,
        Map<String, Value> coreDefaults,
        Map<String, String> envOverrides
    ) {
        if (titleId == null || titleId.isEmpty() || model == null || model.controls().isEmpty()) {
            return null;
        }
        if (store != null) {
            String saved = store.load(titleId);
            if (saved != null && !saved.isEmpty()) {
                model.loadOverridesJson(saved);
            }
        }
        DeviceFacts safeFacts = facts == null ? DeviceFacts.unknown() : facts;
        return new EditCallback() {
            @Override public void onChanged(Control control, Value value) {
                persistOverrides(titleId, model, store);
                if (sink == null || control == null) return;
                if (control.kind == Kind.PRESET) {
                    ResolvedState state = model.resolve(safeFacts, globalDefaults, coreDefaults, envOverrides);
                    for (PresetOption opt : control.presetOptions) {
                        if (opt.value.equals(value.asString())) {
                            for (String memberId : opt.sets.keySet()) {
                                pushEffective(titleId, state.get(memberId), sink);
                            }
                            break;
                        }
                    }
                    return;
                }
                String line = formatLiveLine(control, value);
                if (line != null) sink.send(titleId, line);
            }

            @Override public void onReset(Control control) {
                persistOverrides(titleId, model, store);
                if (sink == null || control == null) return;
                ResolvedState state = model.resolve(safeFacts, globalDefaults, coreDefaults, envOverrides);
                pushEffective(titleId, state.get(control.id), sink);
            }

            @Override public void onResetRecommended(int clearedCount) {
                persistOverrides(titleId, model, store);
                if (sink == null || clearedCount <= 0) return;
                ResolvedState state = model.resolve(safeFacts, globalDefaults, coreDefaults, envOverrides);
                for (ResolvedControl rc : state.controls) {
                    pushEffective(titleId, rc, sink);
                }
            }
        };
    }

    private static void persistOverrides(String titleId, KitControlsModel model, OverrideStore store) {
        if (store == null) return;
        String json = model.overridesToJson();
        if (json == null || "{}".equals(json)) {
            store.clear(titleId);
        } else {
            store.save(titleId, json);
        }
    }

    private static void pushEffective(String titleId, ResolvedControl rc, LiveSink sink) {
        if (rc == null || rc.isLocked()) return;
        String line = formatLiveLine(rc.control, rc.effectiveValue);
        if (line != null) sink.send(titleId, line);
    }

    private static Control parseControl(Map<String, Object> m) {
        String id = asStr(m.get("id"));
        String kindRaw = asStr(m.get("kind"));
        String label = asStr(m.get("label"));
        if (id == null || kindRaw == null || label == null) return null;
        Kind kind = parseKind(kindRaw);
        if (kind == null) return null;

        Control.Builder b = new Control.Builder(id, kind, label);
        String desc = asStr(m.get("description"));
        if (desc != null) b.description(desc);
        Group group = parseGroup(asStr(m.get("group")));
        if (group != null) b.group(group);
        ApplyMode apply = parseApply(asStr(m.get("apply")));
        if (apply != null) b.apply(apply);
        String cap = asStr(m.get("capability"));
        if (cap != null) b.capability(cap);
        if (m.get("order") instanceof Number) b.order(((Number) m.get("order")).intValue());
        if (m.get("quick_menu") instanceof Boolean) b.quickMenu((Boolean) m.get("quick_menu"));
        if (m.get("hidden_on_default") instanceof Boolean) b.hiddenOnDefault((Boolean) m.get("hidden_on_default"));

        Value defVal = toValue(m.get("default"));
        if (defVal != null) b.defaultValue(defVal);

        if (kind == Kind.TOGGLE) {
            if (m.get("labels") instanceof List<?>) {
                List<?> labels = (List<?>) m.get("labels");
                if (labels.size() == 2) {
                    String off = asStr(labels.get(0));
                    String on = asStr(labels.get(1));
                    if (off != null && on != null) b.toggleLabels(off, on);
                }
            }
        } else if (kind == Kind.SLIDER) {
            String vt = asStr(m.get("value_type"));
            Number minN = asNum(m.get("min"));
            Number maxN = asNum(m.get("max"));
            Number stepN = asNum(m.get("step"));
            if (minN == null || maxN == null || stepN == null) return null;
            boolean isFloat = "float".equals(vt) || (vt == null && (isFloatNum(minN) || isFloatNum(maxN) || isFloatNum(stepN)));
            if (isFloat) {
                b.sliderFloat(minN.doubleValue(), maxN.doubleValue(), stepN.doubleValue());
            } else {
                b.sliderInt(minN.longValue(), maxN.longValue(), stepN.longValue());
            }
            String unit = asStr(m.get("unit"));
            if (unit != null) b.unit(unit);
            SliderFormat fmt = parseFormat(asStr(m.get("format")));
            if (fmt != null) b.format(fmt);
        } else if (kind == Kind.CHOICE) {
            if (m.get("options") instanceof List<?>) {
                for (Object item : (List<?>) m.get("options")) {
                    if (item instanceof Map<?, ?>) {
                        @SuppressWarnings("unchecked")
                        Map<String, Object> om = (Map<String, Object>) item;
                        Value ov = toValue(om.get("value"));
                        String ol = asStr(om.get("label"));
                        if (ov != null && ol != null) b.addChoice(new ChoiceOption(ov, ol, asStr(om.get("description"))));
                    }
                }
            }
        } else if (kind == Kind.PRESET) {
            if (m.get("options") instanceof List<?>) {
                for (Object item : (List<?>) m.get("options")) {
                    if (item instanceof Map<?, ?>) {
                        @SuppressWarnings("unchecked")
                        Map<String, Object> om = (Map<String, Object>) item;
                        String ov = asStr(om.get("value"));
                        String ol = asStr(om.get("label"));
                        Map<String, Value> sets = parseValueMap(om.get("sets"));
                        if (ov != null && ol != null) b.addPreset(new PresetOption(ov, ol, asStr(om.get("description")), sets));
                    }
                }
            }
        }

        if (kind != Kind.PRESET && m.get("bind") instanceof Map<?, ?>) {
            @SuppressWarnings("unchecked")
            Bind bind = parseBind((Map<String, Object>) m.get("bind"));
            if (bind != null) b.bind(bind);
        }
        return b.build();
    }

    private static Bind parseBind(Map<String, Object> m) {
        String kind = asStr(m.get("kind"));
        if (kind == null) return null;
        switch (kind) {
            case "live_key":
                return Bind.liveKey(asStr(m.get("key")));
            case "policy":
                return Bind.policy(asStr(m.get("field")));
            case "kit_param": {
                int slot = asInt(m.get("slot"), -1);
                KitParamEncoding enc = parseEncoding(asStr(m.get("encoding")));
                Map<String, Long> map = null;
                if (m.get("map") instanceof Map<?, ?>) {
                    map = new LinkedHashMap<>();
                    for (Map.Entry<?, ?> e : ((Map<?, ?>) m.get("map")).entrySet()) {
                        if (e.getKey() instanceof String && e.getValue() instanceof Number) {
                            map.put((String) e.getKey(), ((Number) e.getValue()).longValue());
                        }
                    }
                }
                return Bind.kitParam(slot, enc, map);
            }
            case "patch_option":
                return Bind.patchOption(asStr(m.get("option_id")), asStr(m.get("needs_marker")));
            case "companion_flag":
                return Bind.companionFlag(asStr(m.get("flag")), asStr(m.get("namespace")));
            default:
                return null;
        }
    }

    private static DeviceRule parseRule(Map<String, Object> m, int trustTier) {
        String id = asStr(m.get("id"));
        if (id == null) return null;
        RulePredicate pred = RulePredicate.always();
        if (m.get("when") instanceof Map<?, ?>) {
            @SuppressWarnings("unchecked")
            RulePredicate p = parsePredicate((Map<String, Object>) m.get("when"));
            if (p != null) pred = p;
        }
        // Tier-2 (unsigned/local) kits must never override driver recommendations.
        String recDriver = trustTier >= 2 ? null : asStr(m.get("recommend_driver"));
        Map<String, Value> sets = parseValueMap(m.get("set"));
        return new DeviceRule(id, pred, recDriver, sets, asStr(m.get("note")));
    }

    private static RulePredicate parsePredicate(Map<String, Object> m) {
        RulePredicate.Builder b = new RulePredicate.Builder();
        if (m.get("backend") instanceof String) {
            int code = backendCode((String) m.get("backend"));
            if (code >= 0) b.backends(code);
        } else if (m.get("backend") instanceof List<?>) {
            List<?> raw = (List<?>) m.get("backend");
            List<Integer> codes = new ArrayList<>();
            for (Object o : raw) {
                int code = backendCode(asStr(o));
                if (code >= 0) codes.add(code);
            }
            if (!codes.isEmpty()) b.backends(toIntArray(codes));
        }
        if (m.get("gpu_vendor") instanceof Number) b.gpuVendor(((Number) m.get("gpu_vendor")).longValue());
        if (m.get("gpu_device") instanceof Number) b.gpuDevice(((Number) m.get("gpu_device")).longValue());
        String mask = asStr(m.get("gpu_device_mask"));
        if (mask != null) b.gpuDeviceMask(mask);
        if (m.get("driver_id") instanceof Number) {
            b.driverIds(((Number) m.get("driver_id")).longValue());
        } else if (m.get("driver_id") instanceof List<?>) {
            List<?> raw = (List<?>) m.get("driver_id");
            long[] ids = new long[raw.size()];
            int n = 0;
            for (Object o : raw) {
                if (o instanceof Number) ids[n++] = ((Number) o).longValue();
            }
            if (n > 0) {
                long[] trimmed = new long[n];
                System.arraycopy(ids, 0, trimmed, 0, n);
                b.driverIds(trimmed);
            }
        }
        Long dvMin = asLongObj(m.get("driver_version_min"));
        Long dvMax = asLongObj(m.get("driver_version_max"));
        if (dvMin != null || dvMax != null) b.driverVersionRange(dvMin, dvMax);
        Long vkMin = asLongObj(m.get("vk_api_min"));
        if (vkMin != null) b.vkApiMin(vkMin);
        Integer rMin = asIntObj(m.get("ram_gb_min"));
        Integer rMax = asIntObj(m.get("ram_gb_max"));
        if (rMin != null || rMax != null) b.ramGbRange(rMin, rMax);
        Integer hMin = asIntObj(m.get("display_hz_min"));
        Integer hMax = asIntObj(m.get("display_hz_max"));
        if (hMin != null || hMax != null) b.displayHzRange(hMin, hMax);
        if (m.get("dual_screen") instanceof Boolean) b.dualScreen((Boolean) m.get("dual_screen"));
        if (m.get("tier") instanceof String) {
            int code = tierCode((String) m.get("tier"));
            if (code >= 0) b.tiers(code);
        }
        if (m.get("feature_all") instanceof List<?>) {
            for (Object o : (List<?>) m.get("feature_all")) {
                String f = asStr(o);
                if (f != null) b.requireFeature(f);
            }
        }
        return b.build();
    }

    private static Map<String, Value> parseValueMap(Object raw) {
        if (!(raw instanceof Map<?, ?>)) return Collections.emptyMap();
        Map<String, Value> out = new LinkedHashMap<>();
        for (Map.Entry<?, ?> e : ((Map<?, ?>) raw).entrySet()) {
            if (e.getKey() instanceof String) {
                Value v = toValue(e.getValue());
                if (v != null) out.put((String) e.getKey(), v);
            }
        }
        return out;
    }

    private static Value toValue(Object raw) {
        if (raw == null) return null;
        if (raw instanceof Boolean) return Value.ofBool((Boolean) raw);
        if (raw instanceof Long || raw instanceof Integer) return Value.ofInt(((Number) raw).longValue());
        if (raw instanceof Double || raw instanceof Float) return Value.ofFloat(((Number) raw).doubleValue());
        if (raw instanceof String) return Value.ofStr((String) raw);
        return null;
    }

    private static Kind parseKind(String s) {
        switch (s.toLowerCase(Locale.ROOT)) {
            case "toggle": return Kind.TOGGLE;
            case "slider": return Kind.SLIDER;
            case "choice": return Kind.CHOICE;
            case "preset": return Kind.PRESET;
            default: return null;
        }
    }

    private static Group parseGroup(String s) {
        if (s == null) return null;
        switch (s.toLowerCase(Locale.ROOT)) {
            case "performance": return Group.PERFORMANCE;
            case "picture": return Group.PICTURE;
            case "speed": return Group.SPEED;
            case "game": return Group.GAME;
            case "advanced": return Group.ADVANCED;
            default: return null;
        }
    }

    private static ApplyMode parseApply(String s) {
        if (s == null) return null;
        if ("live".equalsIgnoreCase(s)) return ApplyMode.LIVE;
        if ("restart".equalsIgnoreCase(s)) return ApplyMode.RESTART;
        return null;
    }

    private static SliderFormat parseFormat(String s) {
        if (s == null) return null;
        switch (s.toLowerCase(Locale.ROOT)) {
            case "integer": return SliderFormat.INTEGER;
            case "decimal1": return SliderFormat.DECIMAL1;
            case "decimal2": return SliderFormat.DECIMAL2;
            case "percent": return SliderFormat.PERCENT;
            default: return null;
        }
    }

    private static KitParamEncoding parseEncoding(String s) {
        if (s == null) return null;
        switch (s.toLowerCase(Locale.ROOT)) {
            case "u32": return KitParamEncoding.U32;
            case "i32": return KitParamEncoding.I32;
            case "f32": return KitParamEncoding.F32;
            case "bool": return KitParamEncoding.BOOL;
            case "enum_u32": return KitParamEncoding.ENUM_U32;
            default: return null;
        }
    }

    private static int backendCode(String wire) {
        if (wire == null) return -1;
        for (GpuBackend b : GpuBackend.values()) {
            if (b.wire.equals(wire)) return b.code;
        }
        return -1;
    }

    private static int tierCode(String wire) {
        if (wire == null) return -1;
        for (DeviceTier t : DeviceTier.values()) {
            if (t.wire.equals(wire)) return t.code;
        }
        return -1;
    }

    private static int[] toIntArray(List<Integer> list) {
        int[] out = new int[list.size()];
        for (int i = 0; i < list.size(); i++) out[i] = list.get(i);
        return out;
    }

    private static String asStr(Object o) { return o instanceof String ? (String) o : null; }
    private static Number asNum(Object o) { return o instanceof Number ? (Number) o : null; }
    private static boolean isFloatNum(Number n) { return n instanceof Double || n instanceof Float; }
    private static int asInt(Object o, int dflt) { return o instanceof Number ? ((Number) o).intValue() : dflt; }
    private static Integer asIntObj(Object o) { return o instanceof Number ? ((Number) o).intValue() : null; }
    private static Long asLongObj(Object o) { return o instanceof Number ? ((Number) o).longValue() : null; }

    /** Minimal RFC 8259 JSON parser (pure Java, zero external deps). */
    static final class JsonParser {
        private final String src;
        private int pos;

        JsonParser(String src) { this.src = src; }

        Object parseValue() {
            skipWs();
            if (pos >= src.length()) return null;
            char c = src.charAt(pos);
            if (c == '{') return parseObject();
            if (c == '[') return parseArray();
            if (c == '"') return parseString();
            if (c == 't' && src.startsWith("true", pos)) { pos += 4; return Boolean.TRUE; }
            if (c == 'f' && src.startsWith("false", pos)) { pos += 5; return Boolean.FALSE; }
            if (c == 'n' && src.startsWith("null", pos)) { pos += 4; return null; }
            return parseNumber();
        }

        private Map<String, Object> parseObject() {
            Map<String, Object> map = new LinkedHashMap<>();
            pos++;
            skipWs();
            if (pos < src.length() && src.charAt(pos) == '}') { pos++; return map; }
            while (pos < src.length()) {
                skipWs();
                if (pos >= src.length() || src.charAt(pos) != '"') break;
                String key = parseString();
                skipWs();
                if (pos >= src.length() || src.charAt(pos) != ':') break;
                pos++;
                map.put(key, parseValue());
                skipWs();
                if (pos >= src.length()) break;
                char sep = src.charAt(pos++);
                if (sep == '}') break;
                if (sep != ',') break;
            }
            return map;
        }

        private List<Object> parseArray() {
            List<Object> list = new ArrayList<>();
            pos++;
            skipWs();
            if (pos < src.length() && src.charAt(pos) == ']') { pos++; return list; }
            while (pos < src.length()) {
                list.add(parseValue());
                skipWs();
                if (pos >= src.length()) break;
                char sep = src.charAt(pos++);
                if (sep == ']') break;
                if (sep != ',') break;
            }
            return list;
        }

        private String parseString() {
            pos++;
            StringBuilder sb = new StringBuilder();
            while (pos < src.length()) {
                char c = src.charAt(pos++);
                if (c == '"') return sb.toString();
                if (c == '\\' && pos < src.length()) {
                    char esc = src.charAt(pos++);
                    switch (esc) {
                        case '"': sb.append('"'); break;
                        case '\\': sb.append('\\'); break;
                        case '/': sb.append('/'); break;
                        case 'b': sb.append('\b'); break;
                        case 'f': sb.append('\f'); break;
                        case 'n': sb.append('\n'); break;
                        case 'r': sb.append('\r'); break;
                        case 't': sb.append('\t'); break;
                        case 'u':
                            if (pos + 4 <= src.length()) {
                                String hex = src.substring(pos, pos + 4);
                                try {
                                    sb.append((char) Integer.parseInt(hex, 16));
                                } catch (NumberFormatException ignored) {
                                    sb.append('\uFFFD');
                                }
                                pos += 4;
                            }
                            break;
                        default: sb.append(esc); break;
                    }
                } else {
                    sb.append(c);
                }
            }
            return sb.toString();
        }

        private Number parseNumber() {
            int start = pos;
            boolean isFloat = false;
            if (pos < src.length() && src.charAt(pos) == '-') pos++;
            while (pos < src.length()) {
                char c = src.charAt(pos);
                if (c >= '0' && c <= '9') {
                    pos++;
                } else if (c == '.' || c == 'e' || c == 'E' || c == '+' || c == '-') {
                    isFloat = true;
                    pos++;
                } else {
                    break;
                }
            }
            String token = src.substring(start, pos);
            if (token.isEmpty()) return null;
            try {
                return isFloat ? (Number) Double.parseDouble(token) : (Number) Long.parseLong(token);
            } catch (NumberFormatException e) {
                return null;
            }
        }

        private void skipWs() {
            while (pos < src.length()) {
                char c = src.charAt(pos);
                if (c == ' ' || c == '\t' || c == '\n' || c == '\r') pos++;
                else break;
            }
        }
    }
}
