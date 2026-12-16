package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"time"

	"github.com/pelletier/go-toml/v2"
)

const version = "0.3.5"
const pluginName = "model-list-plugin"

type targets struct {
	Codex  bool `json:"codex"`
	Claude bool `json:"claude"`
	Pi     bool `json:"pi"`
	Dsh    bool `json:"dsh"`
}

var targetNames = []string{"codex", "claude", "pi", "dsh"}

// targetEnabled reports the target's own switch.  It lets the sync, the status
// and the hooks ask one question in one place when a target joins the list.
func (t targets) enabled(host string) bool {
	switch host {
	case "codex":
		return t.Codex
	case "claude":
		return t.Claude
	case "pi":
		return t.Pi
	case "dsh":
		return t.Dsh
	}
	return false
}

func (t *targets) set(host string, value bool) {
	switch host {
	case "codex":
		t.Codex = value
	case "claude":
		t.Claude = value
	case "pi":
		t.Pi = value
	case "dsh":
		t.Dsh = value
	}
}

type config struct {
	Enabled             bool            `json:"enabled"`
	Targets             targets         `json:"targets"`
	InitializedTargets  map[string]bool `json:"initializedTargets"`
	SyncIntervalSeconds int             `json:"syncIntervalSeconds"`
}

func defaultConfig() config {
	// The pi target starts off: a pi session's own hook turns it on the first
	// time it runs, the same way the other two clients do.  Codex and Claude keep
	// their default so an install with no hook yet still syncs them. DSH is
	// opt-in, even when upgrading: only its bundle writes provider models.
	return config{Targets: targets{Codex: true, Claude: true}, InitializedTargets: map[string]bool{}, SyncIntervalSeconds: 60}
}

type codexState struct {
	OriginalPointer string `json:"originalPointer,omitempty"`
	OriginalLine    string `json:"originalLine,omitempty"`
	HadConfig       bool   `json:"hadConfig"`
	ManagedPath     string `json:"managedPath"`
}

type managedState struct {
	Codex              *codexState                `json:"codex,omitempty"`
	ClaudeSnapshot     map[string]json.RawMessage `json:"claudeSnapshot,omitempty"`
	ClaudeAliases      []string                   `json:"claudeAliases,omitempty"`
	ClaudeLastPicker   json.RawMessage            `json:"claudeLastPicker,omitempty"`
	ClaudeLastSettings map[string]json.RawMessage `json:"claudeLastSettings,omitempty"`
	ClaudeHadSettings  *bool                      `json:"claudeHadSettings,omitempty"`
	// The pi file belongs to the user, so the plugin states what it wrote and
	// what the file held before: everything it did not write is kept when the
	// file is repaired or the target is turned off.

	PiSnapshot     map[string]json.RawMessage `json:"piSnapshot,omitempty"`
	PiLastModels   json.RawMessage            `json:"piLastModels,omitempty"`
	PiLastModelIds []string                   `json:"piLastModelIds,omitempty"`
	PiLastBaseUrl  string                     `json:"piLastBaseUrl,omitempty"`
	PiLastApi      string                     `json:"piLastApi,omitempty"`
	PiHadFile      *bool                      `json:"piHadFile,omitempty"`
}

type state struct {
	Version                 string            `json:"version"`
	Managed                 managedState      `json:"managed"`
	LastSyncAt              string            `json:"lastSyncAt,omitempty"`
	LastSyncAtByTarget      map[string]string `json:"lastSyncAtByTarget,omitempty"`
	LastUpdateCheckAtByHost map[string]string `json:"lastUpdateCheckAtByHost,omitempty"`
	LastUpdateErrorByHost   map[string]string `json:"lastUpdateErrorByHost,omitempty"`
	// LastErrorByHost is the synchronization error of one host.  A host's
	// failure must not be printed under the other host's card, and an error
	// clears only when that host's own sync lands.
	LastErrorByHost map[string]string `json:"lastErrorByHost,omitempty"`
	ModelIDs        []string          `json:"modelIds,omitempty"`
}

type locations struct {
	Data, Config, State, Lock, CodexConfig, CodexCatalog, ClaudeSettings string
	// PiModels is pi's models.json, which the pi target adds and repairs; the
	// plugin never takes the file over, because pi keeps its credentials there.
	PiModels                                                 string
	DshProfile, DshManifest, DshPatch, DshStatus, DshControl string
}

func locationsFor() (locations, error) {
	home, err := os.UserHomeDir()
	if err != nil {
		return locations{}, err
	}
	data := os.Getenv("MODEL_LIST_PLUGIN_DATA")
	if data == "" {
		switch runtime.GOOS {
		case "darwin":
			data = filepath.Join(home, "Library", "Application Support", pluginName)
		case "windows":
			data = filepath.Join(first(os.Getenv("APPDATA"), home), pluginName)
		default:
			data = filepath.Join(first(os.Getenv("XDG_CONFIG_HOME"), filepath.Join(home, ".config")), pluginName)
		}
	}
	codexHome := first(os.Getenv("CODEX_HOME"), filepath.Join(home, ".codex"))
	claudeHome := first(os.Getenv("CLAUDE_CONFIG_DIR"), filepath.Join(home, ".claude"))
	piHome := first(os.Getenv("PI_CODING_AGENT_DIR"), filepath.Join(home, ".pi", "agent"))
	dshHome := first(os.Getenv("DSH_HOME"), filepath.Join(home, ".dsh"))
	profile := first(os.Getenv("DSH_PROFILE"), "web")
	if profile == "." || profile == ".." || profile == "node_modules" || strings.ContainsAny(profile, `/\&|<>^%!?"`+"\r\n") {
		return locations{}, errors.New("invalid DSH profile name")
	}
	profileDir := filepath.Join(dshHome, "profiles", profile)
	// Keep the original web status path; never share controls across profiles.
	syncDir := dshHome
	if profile != "web" {
		syncDir = profileDir
	}
	return locations{
		Data:           data,
		Config:         first(os.Getenv("MODEL_LIST_PLUGIN_CONFIG"), filepath.Join(data, "config.json")),
		State:          filepath.Join(data, "state.json"),
		Lock:           filepath.Join(data, "sync.lock"),
		CodexConfig:    filepath.Join(codexHome, "config.toml"),
		CodexCatalog:   filepath.Join(codexHome, pluginName+"-catalog.json"),
		ClaudeSettings: first(os.Getenv("MODEL_LIST_PLUGIN_CLAUDE_SETTINGS"), filepath.Join(claudeHome, "settings.json")),
		PiModels:       first(os.Getenv("MODEL_LIST_PLUGIN_PI_MODELS"), filepath.Join(piHome, "models.json")),
		DshProfile:     profile,
		DshManifest:    filepath.Join(profileDir, "package.json"),
		DshPatch:       filepath.Join(profileDir, "cordis.patch.yml"),
		DshStatus:      filepath.Join(syncDir, "model-list-sync.json"),
		DshControl:     filepath.Join(syncDir, "model-list-sync.control.json"),
	}, nil
}

func readJSON(path string, target any) error {
	data, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return fmt.Errorf("read %s: %w", path, err)
	}
	if err := json.Unmarshal(data, target); err != nil {
		return fmt.Errorf("invalid JSON in %s: %w", path, err)
	}
	return nil
}

// sameEndpoint reports whether two base URLs name one gateway.  A client
// writes the base it sends requests to, and that form is not fixed: Claude
// Code's settings name https://host/v1 while the desktop session that runs
// this hook exports https://host.  Both reach the same service, so the
// session's credential still belongs to it.  The comparison drops a trailing
// slash and a single trailing /v1, and nothing else -- a genuinely different
// host keeps its key to itself.
func sameEndpoint(a, b string) bool {
	return endpointRoot(a) == endpointRoot(b)
}

func endpointRoot(value string) string {
	value = strings.TrimRight(strings.TrimSpace(value), "/")
	if strings.HasSuffix(strings.ToLower(value), "/v1") {
		value = value[:len(value)-3]
	}
	return strings.TrimRight(value, "/")
}

func loadConfig(path string) (config, error) {
	value := defaultConfig()
	data, err := os.ReadFile(path)
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return value, fmt.Errorf("read %s: %w", path, err)
	}
	if err == nil {
		if err := json.Unmarshal(data, &value); err != nil {
			return value, fmt.Errorf("invalid JSON in %s: %w", path, err)
		}
		var fields map[string]json.RawMessage
		if err := json.Unmarshal(data, &fields); err != nil {
			return value, fmt.Errorf("invalid JSON in %s: %w", path, err)
		}
		if _, exists := fields["initializedTargets"]; !exists {
			value.InitializedTargets = map[string]bool{"codex": true, "claude": true, "pi": false, "dsh": false}
		}
	}
	if value.SyncIntervalSeconds < 0 {
		return value, errors.New("syncIntervalSeconds must be non-negative")
	}
	return value, nil
}

func migrateHostData(loc locations) error {
	if _, err := os.Stat(loc.Config); err == nil {
		return nil
	} else if !errors.Is(err, os.ErrNotExist) {
		return err
	}
	for _, root := range []string{os.Getenv("CLAUDE_PLUGIN_DATA"), os.Getenv("PLUGIN_DATA")} {
		if root == "" || filepath.Clean(root) == filepath.Clean(loc.Data) {
			continue
		}
		oldConfig := filepath.Join(root, "config.json")
		data, err := os.ReadFile(oldConfig)
		if errors.Is(err, os.ErrNotExist) {
			continue
		}
		if err != nil {
			return err
		}
		var cfg config
		if err := json.Unmarshal(data, &cfg); err != nil {
			return fmt.Errorf("invalid JSON in %s: %w", oldConfig, err)
		}
		oldState := filepath.Join(root, "state.json")
		stateData, err := os.ReadFile(oldState)
		if err != nil && !errors.Is(err, os.ErrNotExist) {
			return err
		}
		if len(stateData) > 0 {
			var saved state
			if err := json.Unmarshal(stateData, &saved); err != nil {
				return fmt.Errorf("invalid JSON in %s: %w", oldState, err)
			}
			if err := writeFile(loc.State, stateData); err != nil {
				return err
			}
		}
		return writeFile(loc.Config, data)
	}
	return nil
}

func loadState(path string) (state, error) {
	value := state{Version: version}
	err := readJSON(path, &value)
	return value, err
}

func writeFile(path string, data []byte) error {
	if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
		return err
	}
	f, err := os.CreateTemp(filepath.Dir(path), ".model-list-*.tmp")
	if err != nil {
		return err
	}
	defer os.Remove(f.Name())
	if err = f.Chmod(0600); err == nil {
		_, err = f.Write(data)
	}
	if closeErr := f.Close(); err == nil {
		err = closeErr
	}
	if err != nil {
		return err
	}
	return os.Rename(f.Name(), path)
}

func writeJSON(path string, value any) error {
	data, err := json.MarshalIndent(value, "", "  ")
	if err != nil {
		return err
	}
	return writeFile(path, append(data, '\n'))
}

func removeFile(path string) error {
	err := os.Remove(path)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	return err
}

// A single lock serializes both host hooks and manual commands, including state reads.
func acquireLock(path string, wait time.Duration) (func(), error) {
	if err := os.MkdirAll(filepath.Dir(path), 0700); err != nil {
		return nil, err
	}
	until := time.Now().Add(wait)
	for {
		err := os.Mkdir(path, 0700)
		if err == nil {
			return func() { _ = os.Remove(path) }, nil
		}
		if !errors.Is(err, os.ErrExist) {
			return nil, err
		}
		if info, statErr := os.Stat(path); statErr == nil && time.Since(info.ModTime()) > 2*time.Minute {
			if info.IsDir() {
				_ = os.Remove(path)
			} else {
				_ = removeFile(path)
			}
			continue
		}
		if time.Now().After(until) {
			return nil, errors.New("another model-list-plugin operation is running")
		}
		time.Sleep(100 * time.Millisecond)
	}
}

func codexProvider(path string) (provider, string, error) {
	data, err := os.ReadFile(path)
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return provider{}, "", errors.New("could not read Codex config.toml")
	}
	var document struct {
		ModelProvider  string `toml:"model_provider"`
		OpenAIBaseURL  string `toml:"openai_base_url"`
		ModelProviders map[string]struct {
			BaseURL                 string `toml:"base_url"`
			EnvKey                  string `toml:"env_key"`
			ModelCatalogURL         string `toml:"model_catalog_url"`
			ExperimentalBearerToken string `toml:"experimental_bearer_token"`
			RequiresOpenAIAuth      bool   `toml:"requires_openai_auth"`
		} `toml:"model_providers"`
	}
	if toml.Unmarshal(data, &document) != nil {
		return provider{}, "", errors.New("Codex config.toml is not valid TOML")
	}
	selectedID := first(document.ModelProvider, "openai")
	selected := document.ModelProviders[selectedID]
	result := provider{
		BaseURL:     selected.BaseURL,
		Kind:        "openai",
		AuthEnv:     selected.EnvKey,
		AuthMode:    "bearer",
		MetadataURL: selected.ModelCatalogURL,
	}
	if selectedID == "openai" {
		result.BaseURL = first(document.OpenAIBaseURL, os.Getenv("OPENAI_BASE_URL"))
	}
	if result.AuthEnv != "" {
		key := strings.TrimSpace(os.Getenv(result.AuthEnv))
		if key == "" {
			return result, "", errors.New("the selected Codex provider's API key environment variable is empty")
		}
		result.Credentials = appendCredential(result.Credentials, credential{key, "bearer"})
		return result, key, nil
	}
	if selected.ExperimentalBearerToken != "" {
		key := strings.TrimSpace(selected.ExperimentalBearerToken)
		result.Credentials = appendCredential(result.Credentials, credential{key, "bearer"})
		return result, key, nil
	}
	if selected.RequiresOpenAIAuth || selectedID == "openai" {
		// The client itself reads this credential from auth.json, but the
		// session that runs this hook may carry an older OPENAI_API_KEY in its
		// environment.  Keep both: the listing request uses the one the
		// gateway accepts.
		result.Credentials = appendCredential(result.Credentials, credential{first(os.Getenv("OPENAI_API_KEY")), "bearer"})
		var auth struct {
			APIKey string `json:"OPENAI_API_KEY"`
		}
		if err := readJSON(filepath.Join(filepath.Dir(path), "auth.json"), &auth); err != nil && len(result.Credentials) == 0 {
			return result, "", errors.New("could not read the API key from Codex auth.json")
		}
		result.Credentials = appendCredential(result.Credentials, credential{first(auth.APIKey), "bearer"})
		if len(result.Credentials) > 0 {
			return result, result.Credentials[0].Value, nil
		}
	}
	return result, "", nil
}

// appendCredential adds one key to a provider's candidate list, skipping an
// empty value and a pair already there.  The first candidate is the one the
// client's own configuration names; the rest are what its session carries.
func appendCredential(list []credential, candidate credential) []credential {
	candidate.Value = strings.TrimSpace(candidate.Value)
	if candidate.Value == "" || slices.Contains(list, candidate) {
		return list
	}
	return append(list, candidate)
}

func resolveProvider(loc locations, host string) (provider, string, error) {
	switch host {
	case "codex":
		return codexProvider(loc.CodexConfig)
	case "pi":
		return piProvider(loc.PiModels)
	case "claude":
		var settings struct {
			Env map[string]string `json:"env"`
		}
		if err := readJSON(loc.ClaudeSettings, &settings); err != nil {
			return provider{}, "", errors.New("could not read Claude Code settings.json")
		}
		configured := strings.TrimSpace(first(settings.Env["ANTHROPIC_BASE_URL"]))
		inherited := strings.TrimSpace(first(os.Getenv("ANTHROPIC_BASE_URL")))
		// A session this app started names its gateway in the app's own
		// deployment configuration, not in settings.json.  Reading it is what
		// lets the hook work at all when the user has written no env block.
		desktop := claudeDesktopConfig{}
		if configured == "" && inherited == "" {
			desktop, _ = desktopGateway()
		}
		named := first(configured, desktop.BaseURL)
		result := provider{BaseURL: first(named, inherited), Kind: "anthropic", AuthMode: "x-api-key"}
		result.Credentials = appendCredential(result.Credentials, credential{first(settings.Env["ANTHROPIC_AUTH_TOKEN"]), "anthropic-token"})
		result.Credentials = appendCredential(result.Credentials, credential{first(settings.Env["ANTHROPIC_API_KEY"]), "x-api-key"})
		desktopMode := "x-api-key"
		if scheme := strings.ToLower(desktop.AuthScheme); strings.Contains(scheme, "bearer") {
			desktopMode = "anthropic-token"
		}
		result.Credentials = appendCredential(result.Credentials, credential{desktop.APIKey, desktopMode})
		// A hook runs inside the client session, and that session exports the
		// credential it is using.  A key written in settings.json can be older
		// than the one the app holds (a gateway key replaced in the app, a file
		// edited by hand), so the session's value is kept as a fallback -- but
		// only when it names this same endpoint.  The two URLs rarely match
		// literally -- the file carries a /v1 suffix the session omits -- so the
		// comparison ignores that suffix.  A session started on another gateway
		// must still never hand its key to this URL.  A session whose own
		// environment names no gateway at all was started by the app for the
		// endpoint the app's configuration names, so its key belongs there.
		trustsSession := named != "" && (inherited == "" || sameEndpoint(inherited, named))
		if trustsSession {
			result.Credentials = appendCredential(result.Credentials, credential{first(os.Getenv("ANTHROPIC_AUTH_TOKEN")), "anthropic-token"})
			result.Credentials = appendCredential(result.Credentials, credential{first(os.Getenv("ANTHROPIC_API_KEY")), "x-api-key"})
		}
		if len(result.Credentials) == 0 {
			// No key reached this process.  Name the fix rather than the
			// symptom: the app seals its own copy, so a gateway configured
			// only in the app leaves the hook with nothing to present, and
			// the listing call fails with a bare 401 that says nothing about
			// where the key should come from.
			if desktop.SealedKey {
				return result, "", errors.New("the Claude Desktop app holds the gateway key sealed, so this hook cannot read it; give the hook a key of its own: set ANTHROPIC_AUTH_TOKEN (or ANTHROPIC_API_KEY) in the env block of the Claude Code settings.json this machine uses")
			}
			return result, "", errors.New("no gateway key reached this hook; set ANTHROPIC_AUTH_TOKEN (or ANTHROPIC_API_KEY) in the env block of the Claude Code settings.json this machine uses, or in the environment the client starts this session from")
		}
		primary := result.Credentials[0]
		result.AuthMode = primary.Mode
		return result, primary.Value, nil
	default:
		return provider{}, "", targetError()
	}
}

// piDefaultProvider is the provider id whose models a pi session shows first
// when the file does not name a default.  The first entry does not: models.json
// is a map, so an unset default would otherwise be whichever provider sorted
// last when the file was written.
const piDefaultProvider = "pi"

// piProvider reads the endpoint and key from pi's own models.json: the plugin
// adds and repairs a provider entry there rather than keeping a second copy of
// the key.  A key pi stores through /login lives in auth.json instead, and is
// read here the same way pi reads it.
type piProviderEntry struct {
	BaseURL string `json:"baseUrl"`
	API     string `json:"api"`
	APIKey  string `json:"apiKey"`
}

type piModelsFile struct {
	Providers map[string]piProviderEntry `json:"providers"`
}

func piProvider(path string) (provider, string, error) {
	document, err := readPiDocument(path)
	if err != nil {
		return provider{}, "", err
	}
	providerID := piEntryID(document)
	entry := document.Providers[providerID]
	result := provider{BaseURL: strings.TrimSpace(entry.BaseURL), Kind: "openai", AuthMode: "bearer"}
	if strings.Contains(strings.ToLower(entry.API), "anthropic") {
		result.Kind, result.AuthMode = "anthropic", "x-api-key"
	}
	if resolved, resolveErr := piConfigValue(entry.APIKey); resolveErr == nil {
		result.Credentials = appendCredential(result.Credentials, credential{resolved, result.AuthMode})
	}
	// A session runs with PI_PROVIDER naming its endpoint; that key belongs to
	// this endpoint too, but only when the session names the same URL.
	if strings.TrimSpace(os.Getenv("PI_PROVIDER")) == providerID {
		result.Credentials = appendCredential(result.Credentials, credential{first(os.Getenv("OPENAI_API_KEY")), "bearer"})
		result.Credentials = appendCredential(result.Credentials, credential{first(os.Getenv("ANTHROPIC_API_KEY")), "x-api-key"})
	}
	// pi's /login stores the key outside models.json.  It is offered after the
	// file's own key, so a key the user wrote there stays the one presented.
	result.Credentials = appendCredential(result.Credentials, credential{piStoredKey(path, providerID), result.AuthMode})
	if result.BaseURL == "" {
		return result, "", fmt.Errorf("pi provider %q has no baseUrl in %s", providerID, path)
	}
	if len(result.Credentials) == 0 {
		return result, "", fmt.Errorf("no key for pi provider %q; write one in models.json or sign in with pi's /login", providerID)
	}
	return result, result.Credentials[0].Value, nil
}

// piEntryID names the provider a session runs on, from the parsed file alone.
// PI_PROVIDER names it when the session exports one.  Otherwise the first
// provider that can serve as a source wins: an entry carrying only
// modelOverrides describes a built-in provider and has no endpoint of its own,
// so choosing it would fail even though another provider states a baseUrl.
func piEntryID(document piModelsFile) string {
	if id := strings.TrimSpace(os.Getenv("PI_PROVIDER")); id != "" {
		return id
	}
	ids := make([]string, 0, len(document.Providers))
	for id := range document.Providers {
		ids = append(ids, id)
	}
	slices.Sort(ids)
	for _, id := range ids {
		if strings.TrimSpace(document.Providers[id].BaseURL) != "" {
			return id
		}
	}
	if len(ids) > 0 {
		return ids[0]
	}
	return piDefaultProvider
}

// readPiDocument parses models.json the way pi does: comments and trailing
// commas are accepted, and an absent file is an empty document.
func readPiDocument(path string) (piModelsFile, error) {
	document := piModelsFile{}
	data, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		return document, nil
	}
	if err != nil {
		return document, errors.New("could not read pi models.json")
	}
	if err := json.Unmarshal([]byte(stripJSONComments(string(data))), &document); err != nil {
		return document, errors.New("pi models.json is not valid JSON")
	}
	return document, nil
}

// piConfigValue resolves the two forms models.json accepts that a hook must
// handle itself: a literal key and a $NAME environment reference.  A leading
// !command is executed by pi at request time and is not run from here.
func piConfigValue(value string) (string, error) {
	value = strings.TrimSpace(value)
	if value == "" {
		return "", errors.New("empty")
	}
	if strings.HasPrefix(value, "$$") || strings.HasPrefix(value, "$!") {
		return strings.TrimPrefix(value[1:], ""), nil
	}
	if strings.HasPrefix(value, "!") {
		return "", errors.New("command key")
	}
	if strings.HasPrefix(value, "$") {
		name := strings.TrimSuffix(strings.TrimPrefix(value, "${"), "}")
		name = strings.TrimPrefix(name, "$")
		if name == "" {
			return "", errors.New("empty environment reference")
		}
		return strings.TrimSpace(os.Getenv(name)), nil
	}
	return value, nil
}

// piStoredKey reads the api_key credential pi's /login writes for one provider.
func piStoredKey(path, providerID string) string {
	var auth map[string]struct {
		Type string `json:"type"`
		Key  string `json:"key"`
	}
	if err := readJSON(filepath.Join(filepath.Dir(path), "auth.json"), &auth); err != nil {
		return ""
	}
	entry := auth[providerID]
	if entry.Type != "" && entry.Type != "api_key" {
		return ""
	}
	return strings.TrimSpace(entry.Key)
}

// stripJSONComments removes // comments and trailing commas so models.json,
// which pi documents as accepting both, is read exactly as pi reads it.  A //
// inside a string is kept; the scanner tracks strings so a URL in a key is not
// mistaken for a comment.
func stripJSONComments(input string) string {
	var b strings.Builder
	inString, escaped := false, false
	for i := 0; i < len(input); i++ {
		c := input[i]
		if inString {
			b.WriteByte(c)
			if escaped {
				escaped = false
			} else if c == '\\' {
				escaped = true
			} else if c == '"' {
				inString = false
			}
			continue
		}
		if c == '"' {
			inString = true
			b.WriteByte(c)
			continue
		}
		if c == '/' && i+1 < len(input) && input[i+1] == '/' {
			for i < len(input) && input[i] != '\n' {
				i++
			}
			if i < len(input) {
				b.WriteByte('\n')
			}
			continue
		}
		b.WriteByte(c)
	}
	out := b.String()
	for {
		next := removeTrailingComma(out)
		if next == out {
			return out
		}
		out = next
	}
}

// removeTrailingComma drops a comma that is immediately followed by a closing
// brace or bracket, ignoring whitespace and the comma's own line.
func removeTrailingComma(input string) string {
	for i := 0; i < len(input); i++ {
		if input[i] != ',' {
			continue
		}
		j := i + 1
		for j < len(input) && (input[j] == ' ' || input[j] == '\t' || input[j] == '\r' || input[j] == '\n') {
			j++
		}
		if j < len(input) && (input[j] == '}' || input[j] == ']') {
			return input[:i] + input[i+1:]
		}
	}
	return input
}
