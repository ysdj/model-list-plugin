package main

// The pi target writes into pi's own models.json instead of a plugin-owned
// file, because that is the one place pi reads a gateway's models from.  The
// file is shared with whatever else the user keeps there -- other providers,
// modelOverrides, a $schema -- so each sync replaces one provider's models list
// and leaves every other byte's meaning untouched.

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"regexp"
	"slices"
	"strings"
)

// piThinkingLevels is pi's ladder in its own order.  pi reads the map key by
// key: a string is sent to the provider, null hides the level, and a key left
// out leaves pi's default in place.  Every level is stated so an endpoint that
// reported "low, high, max" does not keep offering pi's default medium.
var piThinkingLevels = []string{"off", "minimal", "low", "medium", "high", "xhigh", "max"}

// piThinkingMap turns the endpoint's effort list into pi's thinkingLevelMap.
// "none" is how some gateways spell off; a gateway that stated nothing at all
// gets pi's standard ladder instead of no map, so /thinking still offers
// something -- an empty map would hide every level but off for a model the
// endpoint calls reasoning-capable.  Levels outside pi's ladder are dropped.
func piThinkingMap(m model) map[string]any {
	if len(m.Efforts) == 0 {
		return nil
	}
	supported := map[string]bool{}
	for _, effort := range m.Efforts {
		if effort == "none" {
			continue
		}
		if slices.Contains(piThinkingLevels, effort) {
			supported[effort] = true
		}
	}
	if len(supported) == 0 {
		return nil
	}
	result := make(map[string]any, len(piThinkingLevels))
	for _, level := range piThinkingLevels {
		if supported[level] {
			result[level] = level
		} else {
			result[level] = nil
		}
	}
	return result
}

// piAnthropicEfforts are the effort values the Anthropic Messages API can
// carry.  Its reasoning is a budget or an adaptive effort, not pi's seven
// steps, so a model behind that API gets only the levels it can express.
var piAnthropicEfforts = []string{"low", "medium", "high", "max"}

// piCompat states what pi cannot detect from the URL.  pi sends
// reasoning_effort only when compat.supportsReasoningEffort is true, and its
// detection knows the public hosts -- not this gateway.  Without this a model
// with a thinkingLevelMap would never receive one.
func piCompat(api string) map[string]any {
	if api == "openai-completions" {
		return map[string]any{"supportsReasoningEffort": true}
	}
	return nil
}

// piCost keeps the rates a user wrote and fills the zeroes a new entry starts
// with.  pi's cost accounting reads all four; a gateway usually states no
// price, and zero is the honest placeholder rather than a guess.
func piCost(existing map[string]any) map[string]any {
	result := map[string]any{"input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0}
	for key, value := range existing {
		result[key] = value
	}
	return result
}

func piInputs(m model) []any {
	inputs := []any{"text"}
	if slices.Contains(m.Inputs, "image") {
		inputs = append(inputs, "image")
	}
	return inputs
}

// piWindow is the window a session can use.  A provider that states an
// effective percentage is saying how much of the published maximum its gateway
// will really pass through, so the smaller number is the one to write.
func piWindow(m model) int {
	window := m.Window
	if m.EffectivePercent > 0 && m.EffectivePercent < 100 {
		window = window * m.EffectivePercent / 100
	}
	if window <= 0 {
		return m.Window
	}
	return window
}

// piMaxTokens is the output cap pi lets a request ask for.  pi requires it to
// be at most the window, and an endpoint that states no cap still needs a
// number: the whole window is the conservative reading.
func piMaxTokens(m model) int {
	window := piWindow(m)
	if window <= 0 {
		window = 128000
	}
	if m.MaxOutput <= 0 {
		return window
	}
	return min(m.MaxOutput, window)
}

// A gateway tag can itself contain a slash, as in model(awsq/kiro).
var piRoutePattern = regexp.MustCompile(`^([^()]+)\([^()]+\)$`)

// Only inherit positive image support, not the base model's window, effort
// ladder or a restriction on a user's entry.
func piRouteSupportsImage(id string, listedInputs map[string][]string, cache publicCache) bool {
	match := piRoutePattern.FindStringSubmatch(id)
	if match == nil {
		return false
	}
	baseID := match[1]
	if inputs, ok := listedInputs[baseID]; ok {
		return slices.Contains(inputs, "image")
	}
	base, ok := cache.lookup(baseID)
	return ok && !base.NonChat && slices.Contains(base.Inputs, "image")
}

// fillPiCapabilities fills the capabilities an endpoint did not state from the
// same public catalogues the window lookup uses.  A gateway that lists only a
// context window would otherwise leave pi unable to send an image to a model
// it serves as a vision model, and would hide thinking on a reasoning model.
// A capability the endpoint did state is never overwritten.
func fillPiCapabilities(models []model, cache publicCache) []model {
	listedInputs := make(map[string][]string)
	for _, m := range models {
		if len(m.Inputs) > 0 {
			listedInputs[m.ID] = m.Inputs
		}
	}
	for index, m := range models {
		if m.Inputs != nil && m.Efforts != nil {
			continue
		}
		meta, _ := cache.lookup(m.ID)
		if meta.NonChat {
			continue
		}
		if m.Inputs == nil {
			if len(meta.Inputs) > 0 {
				models[index].Inputs = meta.Inputs
			} else if piRouteSupportsImage(m.ID, listedInputs, cache) {
				models[index].Inputs = []string{"text", "image"}
			}
		}
		if m.Efforts == nil && len(meta.Efforts) > 0 {
			models[index].Efforts = meta.Efforts
			models[index].DefaultEffort = first(m.DefaultEffort, meta.DefaultEffort)
		}
	}
	return models
}

// piModelEntries is the projection: one entry per conversation model the
// endpoint lists, carrying the fields the endpoint stated.  Generators and
// embeddings were already dropped by normalize, so every entry is usable in
// pi's /model.
func piModelEntries(models []model, api string, previous map[string]json.RawMessage) []any {
	entries := make([]any, 0, len(models))
	for _, m := range claudeOrdered(models) {
		entry := map[string]any{
			"id":   m.ID,
			"name": first(m.Label, m.ID),
		}
		if window := piWindow(m); window > 0 {
			entry["contextWindow"] = window
		}
		entry["maxTokens"] = piMaxTokens(m)
		thinking := piThinkingMap(m)
		entry["reasoning"] = thinking != nil
		if thinking != nil {
			if api == "anthropic-messages" {
				for level, value := range thinking {
					if value != nil && !slices.Contains(piAnthropicEfforts, level) {
						thinking[level] = nil
					}
				}
			}
			entry["thinkingLevelMap"] = thinking
		}
		previous := asObject(jsonAny(previous[m.ID]))
		// A gateway that states no modality has not said "text only"; pi's
		// default would silently drop images from a model the user's earlier
		// entry declared.  State input only when the endpoint stated one, or
		// when there is nothing to inherit.
		if len(m.Inputs) > 0 {
			entry["input"] = piInputs(m)
		} else if previous["input"] == nil {
			entry["input"] = []any{"text"}
		}
		if len(m.InputLimits) > 0 {
			entry["inputLimits"] = m.InputLimits
		}
		// Everything the plugin did not state is taken from the entry that was
		// already there: a user's own prices, a compat key they added, a label.
		for key, value := range previous {
			if _, stated := entry[key]; !stated {
				entry[key] = value
			}
		}
		entry["cost"] = piCost(asObject(previous["cost"]))
		if compat := piCompat(api); compat != nil {
			entry["compat"] = compat
		}
		entries = append(entries, entry)
	}
	return entries
}

func jsonAny(value json.RawMessage) any {
	var result any
	if len(value) > 0 {
		_ = json.Unmarshal(value, &result)
	}
	return result
}

// piModelMap indexes the models already in the file by id, so a sync compares
// against what the user has rather than against an empty projection.
func piModelMap(provider map[string]json.RawMessage) map[string]json.RawMessage {
	result := map[string]json.RawMessage{}
	var models []json.RawMessage
	if err := json.Unmarshal(provider["models"], &models); err != nil {
		return result
	}
	for _, item := range models {
		id := text(asObject(jsonAny(item))["id"])
		if id != "" {
			result[id] = item
		}
	}
	return result
}

// applyPi writes the models list into pi's models.json.  The provider's own
// fields -- baseUrl, api and apiKey, or a key pi's /login stores in auth.json --
// are left as the user and pi wrote them, and only the models list is replaced.
// Everything else in the file is kept, because pi keeps its other providers there.
func applyPi(models []model, loc locations, managed *managedState) error {
	root, hadFile, err := readPiFile(loc.PiModels)
	if err != nil {
		return err
	}
	providers, err := piProviders(root)
	if err != nil {
		return err
	}
	if managed.PiSnapshot == nil {
		managed.PiSnapshot = map[string]json.RawMessage{}
		for key, value := range providers {
			managed.PiSnapshot[key] = value
		}
		had := hadFile
		managed.PiHadFile = &had
	}
	providerID := piProviderID(providers)
	provider := map[string]json.RawMessage{}
	if providers[providerID] != nil {
		if err := json.Unmarshal(providers[providerID], &provider); err != nil || provider == nil {
			return fmt.Errorf("pi provider %s must be an object", providerID)
		}
	} else {
		base, key, err := piNewProvider(loc, providerID)
		if err != nil {
			return err
		}
		provider = map[string]json.RawMessage{"baseUrl": rawJSON(base), "api": rawJSON("openai-completions"), "apiKey": rawJSON(key)}
		providers[providerID] = rawJSON(provider)
	}
	// The models this projection writes carry no per-model api, so the provider
	// entry has to name one.  An entry that already states one keeps it; an
	// entry the user wrote without one gets the OpenAI-compatible default,
	// which is the protocol a /v1/models listing speaks.  apiKey is not filled
	// in: pi resolves a key stored by /login itself, and a key the user wrote
	// there stays the only one in the file.
	api := first(text(jsonAny(provider["api"])), "openai-completions")
	provider["api"] = rawJSON(api)
	entries := piModelEntries(models, api, piModelMap(provider))
	provider["models"] = rawJSON(entries)
	providers[providerID] = rawJSON(provider)
	managed.PiLastModels = provider["models"]
	managed.PiLastModelIds = managed.PiLastModelIds[:0]
	for _, m := range models {
		managed.PiLastModelIds = append(managed.PiLastModelIds, m.ID)
	}
	managed.PiLastBaseUrl = text(jsonAny(provider["baseUrl"]))
	managed.PiLastApi = api
	return writePiFile(loc.PiModels, root, providers)
}

// piNewProvider states the endpoint and key for a provider entry the file does
// not have yet: the key pi's /login stored, paired with the base URL that same
// credential is meant for.
func piNewProvider(loc locations, providerID string) (string, string, error) {
	key := piStoredKey(loc.PiModels, providerID)
	p, _, err := piProvider(loc.PiModels)
	if err != nil {
		return "", "", err
	}
	if p.BaseURL == "" {
		return "", "", fmt.Errorf("pi provider %s is not in %s: write its baseUrl there, or name an existing provider with PI_PROVIDER", providerID, loc.PiModels)
	}
	if key == "" {
		return "", "", fmt.Errorf("pi provider %s has no apiKey in %s; add one there or sign in with pi's /login", providerID, loc.PiModels)
	}
	return p.BaseURL, key, nil
}

// restorePi puts back the provider entry the first sync found.  A models list
// the plugin wrote is replaced by the entry the file held before; an entry the
// plugin created is removed.  A list the user edited after the sync is kept.
// The file itself is removed only when the plugin created it and no provider
// is left in it.
func restorePi(loc locations, managed *managedState) error {
	if managed.PiSnapshot == nil {
		return nil
	}
	root, hadFile, err := readPiFile(loc.PiModels)
	if err != nil || !hadFile {
		managed.PiSnapshot, managed.PiLastModels, managed.PiLastModelIds = nil, nil, nil
		return err
	}
	providers, err := piProviders(root)
	if err != nil {
		return err
	}
	for id, original := range managed.PiSnapshot {
		current := map[string]json.RawMessage{}
		if providers[id] == nil || json.Unmarshal(providers[id], &current) != nil {
			continue
		}
		if !sameJSON(current["models"], managed.PiLastModels) {
			continue
		}
		if original == nil {
			delete(providers, id)
		} else {
			providers[id] = original
		}
	}
	for id := range providers {
		if _, existed := managed.PiSnapshot[id]; !existed {
			// A provider the user added after the sync belongs to them.
			continue
		}
	}
	empty := managed.PiHadFile != nil && !*managed.PiHadFile && len(providers) == 0
	managed.PiSnapshot, managed.PiLastModels, managed.PiLastModelIds = nil, nil, nil
	managed.PiLastBaseUrl, managed.PiLastApi = "", ""
	managed.PiHadFile = nil
	if empty {
		return removeFile(loc.PiModels)
	}
	return writePiFile(loc.PiModels, root, providers)
}

func readPiFile(path string) (map[string]json.RawMessage, bool, error) {
	data, err := os.ReadFile(path)
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return nil, false, err
	}
	if err != nil {
		return map[string]json.RawMessage{}, false, nil
	}
	var root map[string]json.RawMessage
	if err := json.Unmarshal([]byte(stripJSONComments(string(data))), &root); err != nil {
		return nil, true, fmt.Errorf("%s is not a JSON object", path)
	}
	if root == nil {
		root = map[string]json.RawMessage{}
	}
	return root, true, nil
}

func piProviders(root map[string]json.RawMessage) (map[string]json.RawMessage, error) {
	result := map[string]json.RawMessage{}
	if value := root["providers"]; len(value) > 0 {
		if err := json.Unmarshal(value, &result); err != nil || result == nil {
			return nil, errors.New("pi models.json providers must be an object")
		}
	}
	return result, nil
}

// piProviderID is the provider a pi session runs on.  PI_PROVIDER names it and
// the session's extension passes it down; otherwise the first provider with a
// baseUrl is chosen.  An entry carrying only modelOverrides describes a
// built-in provider, not an endpoint, so it cannot be a sync source.
func piProviderID(providers map[string]json.RawMessage) string {
	if id := strings.TrimSpace(os.Getenv("PI_PROVIDER")); id != "" {
		return id
	}
	ids := make([]string, 0, len(providers))
	for id := range providers {
		ids = append(ids, id)
	}
	slices.Sort(ids)
	for _, id := range ids {
		var entry piProviderEntry
		if json.Unmarshal(providers[id], &entry) == nil && strings.TrimSpace(entry.BaseURL) != "" {
			return id
		}
	}
	if len(ids) > 0 {
		return ids[0]
	}
	return piDefaultProvider
}

// writePiFile writes the projection back into pi's file.  $schema is added only
// when the file did not have one: it is the editor schema pi documents, not a
// field the plugin depends on.
func writePiFile(path string, root map[string]json.RawMessage, providers map[string]json.RawMessage) error {
	root["providers"] = rawJSON(providers)
	if root["$schema"] == nil {
		root["$schema"] = rawJSON("https://pi.dev/schemas/models.schema.json")
	}
	return writeJSON(path, root)
}
