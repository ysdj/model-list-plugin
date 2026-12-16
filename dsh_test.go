package main

import (
	"bytes"
	"encoding/json"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"
)

func stubDsh(t *testing.T, loc locations) {
	t.Helper()
	if err := writeJSON(loc.DshManifest, object{"dependencies": object{dshBundle: "link:fixture"}, "dsh": object{"profile": object{"bundles": []string{dshBundle}}}}); err != nil {
		t.Fatal(err)
	}
}

func TestDshDefaultSourceUsesRepositoryURL(t *testing.T) {
	if dshSource != "https://github.com/ysdj/model-list-plugin" {
		t.Fatalf("unexpected DSH fallback source: %q", dshSource)
	}
}

func TestDshMigration(t *testing.T) {
	cfg := defaultConfig()
	if !validHost("dsh", false) || cfg.Targets.Dsh || !cfg.Targets.Codex || !cfg.Targets.Claude || cfg.Targets.Pi || cfg.SyncIntervalSeconds != 60 {
		t.Fatal("unexpected defaults")
	}
	loc, _ := isolationFixture(t)
	for _, old := range []string{`{"targets":{"codex":false,"claude":true,"pi":true}}`, `{"targets":{"codex":false,"claude":true,"pi":true},"initializedTargets":{"pi":true}}`} {
		if err := writeFile(loc.Config, []byte(old)); err != nil {
			t.Fatal(err)
		}
		got, err := loadConfig(loc.Config)
		if err != nil || got.Targets != (targets{Claude: true, Pi: true}) || got.InitializedTargets["dsh"] {
			t.Fatal("legacy target changed", err)
		}
	}
	if err := run([]string{"hook", "--host", "dsh", "--startup"}); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(loc.DshControl); !os.IsNotExist(err) {
		t.Fatal("hook scheduled DSH")
	}
	t.Setenv("DSH_PROFILE", "work")
	other, err := locationsFor()
	if err != nil || other.DshControl == loc.DshControl || other.DshStatus == loc.DshStatus || other.DshPatch == loc.DshPatch {
		t.Fatal("profiles share data")
	}
}

// Simulate the bundle replying to one request. A previous success is not an acknowledgement.
func runWithReport(t *testing.T, loc locations, cmd string, failed bool) error {
	t.Helper()
	previous, _ := dshGate(loc)
	done := make(chan error, 1)
	stop := make(chan struct{})
	go func() {
		ticker := time.NewTicker(5 * time.Millisecond)
		defer ticker.Stop()
		for {
			select {
			case <-stop:
				done <- nil
				return
			case <-ticker.C:
				gate, err := dshGate(loc)
				if err != nil || !gate.Enabled || gate.RequestedAt == "" || gate.RequestedAt == previous.RequestedAt {
					continue
				}
				report := object{"writer": dshBundle, "profile": loc.DshProfile, "requestAt": gate.RequestedAt, "at": gate.RequestedAt, "routes": []object{{"total": 3}, {"total": 1}}}
				if failed {
					report["failures"] = []string{"discard raw service text"}
				}
				done <- writeJSON(loc.DshStatus, report)
				return
			}
		}
	}()
	err := run([]string{cmd, "--host=dsh"})
	close(stop)
	if writeErr := <-done; writeErr != nil {
		t.Fatal(writeErr)
	}
	return err
}

func TestDshEnableSyncDisableAndStatus(t *testing.T) {
	loc, _ := isolationFixture(t)
	stubDsh(t, loc)
	patch := []byte("# profile owned by DSH only\n- id: llm-pi-ai\n  config: !!js ctx.settings\n")
	if err := writeFile(loc.DshPatch, patch); err != nil {
		t.Fatal(err)
	}
	if err := runWithReport(t, loc, "enable", false); err != nil {
		t.Fatal(err)
	}
	cfg, err := loadConfig(loc.Config)
	if err != nil || !cfg.Enabled || cfg.Targets != (targets{Dsh: true}) || !cfg.InitializedTargets["dsh"] {
		t.Fatal("wrong selection", err)
	}
	if err := runWithReport(t, loc, "sync", true); err == nil || strings.Contains(err.Error(), "raw service") {
		t.Fatal("missing or unsafe error")
	}
	saved, _ := loadState(loc.State)
	if saved.LastErrorByHost["dsh"] == "" {
		t.Fatal("missing failure")
	}
	if err := runWithReport(t, loc, "sync", false); err != nil {
		t.Fatal(err)
	}
	saved, _ = loadState(loc.State)
	out := status(cfg, loc, saved, "dsh")
	if saved.LastErrorByHost["dsh"] != "" || saved.LastSyncAtByTarget["dsh"] == "" || out["modelCount"] != 4 || out["paths"].(object)["dshPatch"] != loc.DshPatch || out["sources"].(object)["dsh"].(object)["writer"] != dshBundle || out["sources"].(object)["dsh"].(object)["writerBasis"] != "configured" || out["sources"].(object)["dsh"].(object)["runtime"] != "unknown" {
		t.Fatal("missing status")
	}
	if err := run([]string{"disable", "--host", "dsh"}); err != nil {
		t.Fatal(err)
	}
	cfg, _ = loadConfig(loc.Config)
	if cfg.Enabled || cfg.Targets.Dsh || dshStatus(loc)["writer"] != "none" {
		t.Fatal("not paused")
	}
	if err := run([]string{"sync", "--force", "--host", "dsh"}); err == nil {
		t.Fatal("forced sync bypassed pause")
	}
	if err := runWithReport(t, loc, "enable", true); err == nil {
		t.Fatal("expected failed enable")
	}
	if gate, err := dshGate(loc); err != nil || gate.Enabled {
		t.Fatal("pause not restored")
	}
	if err := run([]string{"enable", "--host", "dsh", "--defer"}); err != nil {
		t.Fatal(err)
	}
	if err := run([]string{"disable"}); err != nil {
		t.Fatal(err)
	}
	if gate, err := dshGate(loc); err != nil || gate.Enabled {
		t.Fatal("global pause failed")
	}
	if after, err := os.ReadFile(loc.DshPatch); err != nil || !bytes.Equal(patch, after) {
		t.Fatal("CLI edited DSH models")
	}
}

func TestDshPackageLifecycle(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("POSIX DSH CLI stand-in")
	}
	loc, _ := isolationFixture(t)
	dir := filepath.Join(loc.Data, "bundle")
	if err := writeJSON(filepath.Join(dir, "package.json"), object{"name": dshBundle}); err != nil {
		t.Fatal(err)
	}
	t.Setenv("MODEL_LIST_PLUGIN_DSH_BUNDLE", dir)
	t.Setenv("MODEL_LIST_PLUGIN_DSH_EXECUTABLE", filepath.Join(loc.Data, "dsh"))
	t.Setenv("TEST_MANIFEST", loc.DshManifest)
	if err := os.MkdirAll(filepath.Dir(loc.DshManifest), 0700); err != nil {
		t.Fatal(err)
	}
	script := `#!/bin/sh
set -eu
test "$1 $2 $3" = "plugin --profile web"
case "$4" in
add) test "$5" = "$MODEL_LIST_PLUGIN_DSH_BUNDLE"
 echo '{"dependencies":{"dsh-model-list-sync":"local"},"dsh":{"profile":{"bundles":["dsh-model-list-sync"]}}}' > "$TEST_MANIFEST" ;;
remove) test "$5" = "dsh-model-list-sync"
 echo '{}' > "$TEST_MANIFEST" ;;
*) exit 1 ;;
esac
`
	if err := os.WriteFile(os.Getenv("MODEL_LIST_PLUGIN_DSH_EXECUTABLE"), []byte(script), 0700); err != nil {
		t.Fatal(err)
	}
	cfg := defaultConfig()
	cfg.Enabled = true
	if err := writeJSON(loc.Config, cfg); err != nil {
		t.Fatal(err)
	}
	for _, cmd := range []string{"install", "install", "disable", "uninstall"} {
		if err := run([]string{cmd, "--host", "dsh"}); err != nil {
			t.Fatal(err)
		}
		if dshStatus(loc)["installed"] != (cmd != "uninstall") {
			t.Fatal("wrong installation state")
		}
	}
	got, err := loadConfig(loc.Config)
	if err != nil || !got.Enabled || got.Targets != cfg.Targets {
		t.Fatal("uninstall affected other targets")
	}
	t.Setenv("MODEL_LIST_PLUGIN_DSH_EXECUTABLE", filepath.Join(loc.Data, "missing"))
	if err := run([]string{"install", "--host", "dsh"}); err == nil {
		t.Fatal("failed install reported success")
	}
	after, _ := loadConfig(loc.Config)
	if after.Targets.Dsh {
		t.Fatal("failed install persisted")
	}
}

func TestDshFailureDoesNotBlockOtherTargets(t *testing.T) {
	loc, _ := isolationFixture(t)
	cfg := defaultConfig()
	cfg.Targets.Pi = true
	cfg.Targets.Dsh = true
	saved := state{}
	if _, err := syncModels(cfg, loc, &saved, ""); err == nil || saved.LastErrorByHost["dsh"] == "" || len(saved.LastSyncAtByTarget) != 3 {
		t.Fatal("failed DSH bundle blocked a different target")
	}
	stubDsh(t, loc)
	if err := writeJSON(loc.DshStatus, object{"profile": "web", "writer": dshBundle, "error": "discard raw service text"}); err != nil {
		t.Fatal(err)
	}
	b, _ := json.Marshal(status(cfg, loc, saved, "dsh"))
	if bytes.Contains(b, []byte("raw service")) {
		t.Fatal("echoed a raw error")
	}
}
