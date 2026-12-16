package main

import (
	"bytes"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

// Even CLI tests must use only the temporary clients and the local gateway.
func isolationFixture(t *testing.T) (locations, string) {
	t.Helper()
	root := t.TempDir()
	for _, key := range []string{"MODEL_LIST_PLUGIN_CONFIG", "MODEL_LIST_PLUGIN_CLAUDE_SETTINGS", "MODEL_LIST_PLUGIN_PI_MODELS",
		"CLAUDE_PLUGIN_DATA", "PLUGIN_DATA", "ANTHROPIC_BASE_URL", "ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "OPENAI_API_KEY", "PI_PROVIDER"} {
		t.Setenv(key, "")
	}
	t.Setenv("MODEL_LIST_PLUGIN_DATA", filepath.Join(root, "data"))
	t.Setenv("MODEL_LIST_PLUGIN_CODEX_EXECUTABLE", filepath.Join(root, "missing-codex"))
	t.Setenv("CODEX_HOME", filepath.Join(root, "codex"))
	t.Setenv("CLAUDE_CONFIG_DIR", filepath.Join(root, "claude"))
	t.Setenv("PI_CODING_AGENT_DIR", filepath.Join(root, "pi"))
	t.Setenv("DSH_HOME", filepath.Join(root, "dsh"))
	t.Setenv("DSH_PROFILE", "web")
	loc, err := locationsFor()
	if err != nil {
		t.Fatal(err)
	}
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/broken/v1/models":
			w.WriteHeader(http.StatusServiceUnavailable)
		case "/pi/v1/models":
			_, _ = w.Write([]byte(`{"data":[
				{"id":"p1","context_window":128000,"input":["text"],"supported_efforts":["low"]},
				{"id":"p2","context_window":128000,"input":["text"],"supported_efforts":["low"]}]}`))
		default:
			_, _ = w.Write([]byte(`{"data":[{"id":"one","context_window":128000}]}`))
		}
	}))
	t.Cleanup(server.Close)
	if err := writeFile(loc.CodexConfig, []byte("openai_base_url = '"+server.URL+"'\n")); err != nil {
		t.Fatal(err)
	}
	if err := writeJSON(loc.ClaudeSettings, object{"env": object{"ANTHROPIC_BASE_URL": server.URL, "ANTHROPIC_API_KEY": "fixture"}}); err != nil {
		t.Fatal(err)
	}
	if err := writeJSON(loc.PiModels, object{"providers": object{"test": object{"baseUrl": server.URL + "/pi", "apiKey": "fixture"}}}); err != nil {
		t.Fatal(err)
	}
	return loc, server.URL
}

func TestSyncContinuesAfterFetchFailure(t *testing.T) {
	loc, url := isolationFixture(t)
	if err := writeFile(loc.CodexConfig, []byte("openai_base_url = '"+url+"/broken'\n")); err != nil {
		t.Fatal(err)
	}
	cfg := defaultConfig()
	cfg.Targets.Pi = true
	saved := state{
		LastSyncAtByTarget: map[string]string{"codex": "old"},
		LastErrorByHost:    map[string]string{"claude": "old", "pi": "old", "dsh": "unrelated"},
	}
	count, err := syncModels(cfg, loc, &saved, "")
	if count != 1 || err == nil || !strings.Contains(err.Error(), "503") || !slices.Equal(saved.ModelIDs, []string{"one"}) {
		t.Fatalf("expected Claude catalog as first success: count=%d ids=%v err=%v", count, saved.ModelIDs, err)
	}
	disk, err := loadState(loc.State)
	if err != nil || disk.LastSyncAtByTarget["codex"] != "old" || disk.LastSyncAtByTarget["claude"] == "" ||
		disk.LastSyncAtByTarget["pi"] == "" || len(disk.LastErrorByHost) != 2 || disk.LastErrorByHost["dsh"] != "unrelated" ||
		!strings.Contains(disk.LastErrorByHost["codex"], "503") || !slices.Equal(disk.ModelIDs, saved.ModelIDs) ||
		!slices.Equal(disk.Managed.PiLastModelIds, []string{"p1", "p2"}) {
		t.Fatalf("wrong persisted partial result: %+v err=%v", disk, err)
	}
}

func TestSyncJoinsSnapshotAndProjectionErrors(t *testing.T) {
	loc, url := isolationFixture(t)
	// A directory at a snapshot path fails even for a privileged test user.
	for _, path := range []string{loc.CodexCatalog, loc.DshControl} {
		if err := os.MkdirAll(path, 0700); err != nil {
			t.Fatal(err)
		}
	}
	settings := object{"env": object{"ANTHROPIC_BASE_URL": url, "ANTHROPIC_API_KEY": "fixture"}, "modelSettings": false}
	if err := writeJSON(loc.ClaudeSettings, settings); err != nil {
		t.Fatal(err)
	}
	cfg := defaultConfig()
	cfg.Targets.Pi, cfg.Targets.Dsh = true, true
	saved := state{}
	count, err := syncModels(cfg, loc, &saved, "")
	joined, ok := err.(interface{ Unwrap() []error })
	if !ok || len(joined.Unwrap()) != 3 || count != 2 || !slices.Equal(saved.ModelIDs, []string{"p1", "p2"}) {
		t.Fatalf("expected three errors and successful pi sync: count=%d ids=%v err=%v", count, saved.ModelIDs, err)
	}
	for _, name := range []string{"codex", "claude", "dsh"} {
		if !strings.Contains(err.Error(), name+":") || saved.LastErrorByHost[name] == "" || saved.LastSyncAtByTarget[name] != "" {
			t.Fatalf("missing %s failure: %+v err=%v", name, saved, err)
		}
	}
	if !strings.Contains(saved.LastErrorByHost["claude"], "modelSettings") || saved.LastSyncAtByTarget["pi"] == "" {
		t.Fatalf("unrelated snapshots blocked projection: %+v", saved)
	}
}

func TestSyncStateWriteFailureDiscardsProjectionAliases(t *testing.T) {
	for _, host := range []string{"claude", "pi"} {
		t.Run(host, func(t *testing.T) {
			loc, _ := isolationFixture(t)
			cfg := defaultConfig()
			cfg.Targets.Pi = true
			saved := state{
				Managed:            managedState{ClaudeAliases: []string{"old"}, PiLastModelIds: []string{"old", "older"}},
				LastSyncAtByTarget: map[string]string{host: "before"},
				ModelIDs:           []string{"before"},
			}
			// Make state serialization fail *after* the selected host has written
			// its file and reused its aliases slice, without filesystem tricks.
			path := loc.ClaudeSettings
			if host == "claude" {
				saved.Managed.PiLastModels = json.RawMessage("{")
			} else {
				path = loc.PiModels
				saved.Managed.ClaudeLastPicker = json.RawMessage("{")
			}
			before, err := os.ReadFile(path)
			if err != nil {
				t.Fatal(err)
			}
			count, err := syncModels(cfg, loc, &saved, host)
			var marshalErr *json.MarshalerError
			if count != 0 || !errors.As(err, &marshalErr) || saved.LastErrorByHost[host] == "" ||
				saved.LastSyncAtByTarget[host] != "before" || !slices.Equal(saved.ModelIDs, []string{"before"}) ||
				!slices.Equal(saved.Managed.ClaudeAliases, []string{"old"}) || !slices.Equal(saved.Managed.PiLastModelIds, []string{"old", "older"}) {
				t.Fatalf("failed transaction leaked into state: %+v count=%d err=%v", saved, count, err)
			}
			if after, err := os.ReadFile(path); err != nil || !bytes.Equal(before, after) {
				t.Fatalf("projection was not rolled back: %s err=%v", after, err)
			}
		})
	}
}

func TestBatchEnableRequiresSelectedTarget(t *testing.T) {
	loc, _ := isolationFixture(t)
	if err := writeJSON(loc.Config, config{}); err != nil {
		t.Fatal(err)
	}
	if err := run([]string{"enable"}); err == nil || !strings.Contains(err.Error(), "--host") {
		t.Fatalf("expected guidance to select a host: %v", err)
	}
	if cfg, err := loadConfig(loc.Config); err != nil || cfg.Enabled {
		t.Fatalf("empty selection was enabled: %+v err=%v", cfg, err)
	}
}

func TestBatchEnableKeepsOnlySuccessfulNewTargets(t *testing.T) {
	loc, _ := isolationFixture(t)
	if err := writeFile(loc.ClaudeSettings, []byte("{")); err != nil {
		t.Fatal(err)
	}
	if err := run([]string{"enable"}); err == nil || !strings.Contains(err.Error(), "claude:") {
		t.Fatalf("expected partial enable error: %v", err)
	}
	cfg, err := loadConfig(loc.Config)
	if err != nil || !cfg.Enabled || !cfg.Targets.Codex || cfg.Targets.Claude {
		t.Fatalf("wrong enabled targets: %+v err=%v", cfg, err)
	}
	if _, err := os.Stat(loc.CodexCatalog); err != nil {
		t.Fatal(err)
	}
	before, err := os.ReadFile(loc.Config)
	if err != nil {
		t.Fatal(err)
	}
	if err := run([]string{"enable", "--host", "claude"}); err == nil {
		t.Fatal("expected repeated enable to fail")
	}
	if after, err := os.ReadFile(loc.Config); err != nil || !bytes.Equal(before, after) {
		t.Fatalf("failed enable changed existing configuration: %s err=%v", after, err)
	}
	saved, err := loadState(loc.State)
	if err != nil || saved.Managed.Codex == nil || saved.LastSyncAtByTarget["codex"] == "" || saved.LastErrorByHost["claude"] == "" {
		t.Fatalf("partial enable lost state: %+v err=%v", saved, err)
	}
}
