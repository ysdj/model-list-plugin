package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"sort"
	"strconv"
	"strings"
	"time"
)

type snapshot struct {
	path     string
	contents []byte
	exists   bool
}

func snapshots(paths ...string) ([]snapshot, error) {
	result := make([]snapshot, 0, len(paths))
	for _, path := range paths {
		data, err := os.ReadFile(path)
		if err != nil && !errors.Is(err, os.ErrNotExist) {
			return nil, err
		}
		result = append(result, snapshot{path: path, contents: data, exists: err == nil})
	}
	return result, nil
}

func rollback(files []snapshot) error {
	var failures []error
	for _, file := range files {
		var err error
		if file.exists {
			err = writeFile(file.path, file.contents)
		} else {
			err = removeFile(file.path)
		}
		if err != nil {
			failures = append(failures, err)
		}
	}
	return errors.Join(failures...)
}

func transaction(loc locations, action func() error) error {
	return targetTransaction(loc, "", action)
}

// Only a global operation may snapshot or restore other hosts' files.
func targetTransaction(loc locations, host string, action func() error) error {
	var paths []string
	if host == "" || host == "codex" {
		paths = append(paths, loc.CodexConfig, loc.CodexCatalog)
	}
	if host == "" || host == "claude" {
		paths = append(paths, loc.ClaudeSettings)
	}
	if host == "" || host == "pi" {
		paths = append(paths, loc.PiModels)
	}
	if (host == "" || host == "dsh") && loc.DshControl != "" {
		paths = append(paths, loc.DshControl)
	}
	files, err := snapshots(append(paths, loc.State, loc.Config)...)
	if err != nil {
		return err
	}
	if err := action(); err != nil {
		if restoreErr := rollback(files); restoreErr != nil {
			return errors.Join(err, fmt.Errorf("could not restore previous files: %w", restoreErr))
		}
		return err
	}
	return nil
}

func syncModels(cfg config, loc locations, saved *state, host string) (int, error) {
	return syncTargets(cfg.Targets, loc, saved, host, nil)
}

// syncTargets commits one target at a time. For enable, requested is the
// original selection and enabling tracks only changes that actually landed.
func syncTargets(requested targets, loc locations, saved *state, host string, enabling *config) (int, error) {
	var failures []error
	var count int
	synced := false
	for _, name := range targetNames {
		if !requested.enabled(name) || (host != "" && host != name) {
			continue
		}
		var next *config
		if enabling != nil {
			cfg := *enabling
			if !cfg.Enabled {
				// A global disable retained the selection, not active targets.
				cfg.Targets = targets{}
			}
			cfg.Enabled = true
			cfg.Targets.set(name, true)
			next = &cfg
		}
		n, err := syncTarget(loc, saved, name, !synced, next)
		if err != nil {
			saved.LastErrorByHost = maps.Clone(saved.LastErrorByHost)
			setLastError(saved, name, err.Error())
			failures = append(failures, fmt.Errorf("%s: %w", name, errors.Join(err, writeJSON(loc.State, saved))))
			continue
		}
		if enabling != nil {
			*enabling = *next
		}
		// modelCount describes the first successful catalog in target order,
		// not the sum of the projections of potentially identical catalogs.
		if !synced {
			count, synced = n, true
		}
	}
	if enabling != nil && !synced && len(failures) == 0 {
		return 0, errors.New("no targets selected; use enable --host HOST")
	}
	return count, errors.Join(failures...)
}

func fetchTargetModels(loc locations, name string) ([]model, error) {
	ctx, cancel := context.WithTimeout(context.Background(), 17*time.Second)
	defer cancel()
	p, key, err := resolveProvider(loc, name)
	if err != nil {
		return nil, err
	}
	models, err := fetchCatalog(ctx, p, key)
	if err != nil {
		return nil, err
	}
	needPi := name == "pi" && slices.ContainsFunc(models, func(m model) bool { return m.Inputs == nil || m.Efforts == nil })
	needWindow := slices.ContainsFunc(models, func(m model) bool { return m.Window == 0 })
	if needPi || needWindow {
		public := loadPublicContexts(ctx, loc.Data)
		if needPi {
			models = fillPiCapabilities(models, public)
		}
		if needWindow {
			models = fillPublicContexts(models, public)
		}
	}
	if len(models) == 0 {
		return nil, errors.New("provider returned no conversation models")
	}
	return models, nil
}

func syncTarget(loc locations, saved *state, name string, primary bool, enabling *config) (int, error) {
	var models []model
	if name != "dsh" {
		var err error
		models, err = fetchTargetModels(loc, name)
		if err != nil {
			return 0, err
		}
	}
	// Stage every in-place mutation, including the slices reused by the
	// projections. A file rollback must leave the in-memory baseline intact.
	next := *saved
	next.LastSyncAtByTarget = maps.Clone(saved.LastSyncAtByTarget)
	next.LastErrorByHost = maps.Clone(saved.LastErrorByHost)
	count := len(models)
	err := targetTransaction(loc, name, func() error {
		var err error
		switch name {
		case "codex":
			err = applyCodex(models, loc, &next.Managed)
		case "claude":
			next.Managed.ClaudeAliases = slices.Clone(saved.Managed.ClaudeAliases)
			err = applyClaude(models, loc, &next.Managed)
		case "pi":
			next.Managed.PiLastModelIds = slices.Clone(saved.Managed.PiLastModelIds)
			err = applyPi(models, loc, &next.Managed)
		case "dsh":
			// Only the bundle projects DSH models. Its acknowledgement gives
			// us a count, but no model IDs to store in the CLI state.
			if enabling != nil {
				count, err = enableDshSync(loc)
			} else {
				count, err = requestDshSync(loc)
			}
		default:
			return targetError()
		}
		if err != nil {
			return err
		}
		now := time.Now().UTC().Format(time.RFC3339Nano)
		if next.LastSyncAtByTarget == nil {
			next.LastSyncAtByTarget = map[string]string{}
		}
		next.LastSyncAtByTarget[name] = now
		next.LastSyncAt, next.Version = now, version
		clearLastError(&next, name)
		if primary && name != "dsh" {
			next.ModelIDs = make([]string, len(models))
			for i, m := range models {
				next.ModelIDs[i] = m.ID
			}
		}
		if err := writeJSON(loc.State, next); err != nil {
			return err
		}
		if enabling != nil {
			return writeJSON(loc.Config, enabling)
		}
		return nil
	})
	if err != nil {
		return 0, err
	}
	*saved = next
	return count, nil
}

// setLastError records one host's synchronization failure.
func setLastError(saved *state, host, message string) {
	if saved.LastErrorByHost == nil {
		saved.LastErrorByHost = map[string]string{}
	}
	saved.LastErrorByHost[host] = message
}

// clearLastError forgets the named hosts' failures.  A successful Claude
// sync must neither show nor erase a Codex failure.
func clearLastError(saved *state, hosts ...string) {
	for _, host := range hosts {
		delete(saved.LastErrorByHost, host)
	}
}

func disable(cfg config, loc locations, saved *state) error {
	return transaction(loc, func() error {
		if err := restoreCodex(loc, &saved.Managed); err != nil {
			return err
		}
		if err := restoreClaude(loc, &saved.Managed); err != nil {
			return err
		}
		if err := restorePi(loc, &saved.Managed); err != nil {
			return err
		}
		cfg.Enabled = false
		if cfg.Targets.Dsh {
			if err := setDshEnabled(loc, false); err != nil {
				return err
			}
		}
		cfg.InitializedTargets = map[string]bool{"codex": true, "claude": true, "pi": true, "dsh": true}
		saved.LastErrorByHost = nil
		if err := writeJSON(loc.State, saved); err != nil {
			return err
		}
		return writeJSON(loc.Config, cfg)
	})
}

func status(cfg config, loc locations, saved state, host string) object {
	safeURL := func(value string) string {
		if value == "" {
			return ""
		}
		u, err := endpoint(value)
		if err != nil {
			return "invalid URL"
		}
		u.RawQuery = ""
		return u.String()
	}
	sources := object{}
	for _, name := range targetNames {
		if host != "" && host != name {
			continue
		}
		if name == "dsh" {
			sources[name] = dshStatus(loc)
			continue
		}
		p, key, err := resolveProvider(loc, name)
		source := object{"baseUrl": safeURL(p.BaseURL), "catalogUrl": safeURL(p.MetadataURL), "authConfigured": key != ""}
		if err != nil {
			source["error"] = err.Error()
		}
		sources[name] = source
	}
	out := object{"version": version, "enabled": cfg.Enabled, "targets": cfg.Targets,
		"syncIntervalSeconds": cfg.SyncIntervalSeconds,
		"sources":             sources,
		"lastSyncAt":          saved.LastSyncAt, "lastSyncAtByTarget": saved.LastSyncAtByTarget, "lastErrorByHost": saved.LastErrorByHost, "modelCount": len(saved.ModelIDs), "modelIds": saved.ModelIDs,
		"lastUpdateCheckAtByHost": saved.LastUpdateCheckAtByHost, "lastUpdateErrorByHost": saved.LastUpdateErrorByHost,
		"paths": object{"config": loc.Config, "dataRoot": loc.Data, "codexCatalog": loc.CodexCatalog, "codexConfig": loc.CodexConfig, "claudeSettings": loc.ClaudeSettings, "piModels": loc.PiModels,
			"dshPatch": loc.DshPatch, "dshStatus": loc.DshStatus, "dshControl": loc.DshControl}}
	if host == "dsh" {
		source := sources[host].(object)
		out["modelCount"], out["lastSyncAt"] = source["modelCount"], source["lastPass"]
		delete(out, "modelIds")
	}
	return out
}

func parseArgs(args []string) (string, map[string]string, error) {
	command := "status"
	if len(args) > 0 && !strings.HasPrefix(args[0], "-") {
		command, args = args[0], args[1:]
	}
	options := make(map[string]string)
	for i := 0; i < len(args); i++ {
		item := args[i]
		if !strings.HasPrefix(item, "--") {
			return "", nil, fmt.Errorf("unexpected argument %q", item)
		}
		name, value, hasValue := strings.Cut(strings.TrimPrefix(item, "--"), "=")
		if !hasValue && i+1 < len(args) && !strings.HasPrefix(args[i+1], "--") {
			i++
			value, hasValue = args[i], true
		}
		if !hasValue {
			value = "true"
		}
		options[name] = value
	}
	return command, options, nil
}

func hostExecutable(host string) string {
	if path := os.Getenv("MODEL_LIST_PLUGIN_" + strings.ToUpper(host) + "_EXECUTABLE"); path != "" {
		return path
	}
	if path, err := exec.LookPath(host); err == nil {
		return path
	}
	home, _ := os.UserHomeDir()
	directories := []string{filepath.Join(home, ".local", "bin"), "/opt/homebrew/bin", "/usr/local/bin"}
	if runtime.GOOS == "windows" {
		directories = []string{filepath.Join(home, ".local", "bin"), filepath.Join(os.Getenv("APPDATA"), "npm")}
	}
	names := []string{host}
	if runtime.GOOS == "windows" {
		names = []string{host + ".exe", host + ".cmd"}
	}
	var candidates []string
	for _, dir := range directories {
		for _, name := range names {
			candidates = append(candidates, filepath.Join(dir, name))
		}
	}
	if host == "codex" && runtime.GOOS == "darwin" {
		codexHome := first(os.Getenv("CODEX_HOME"), filepath.Join(home, ".codex"))
		candidates = append(candidates, filepath.Join(codexHome, "plugins", "cache", "openai-bundled", "codex-cli", "CodexCLI.app", "Contents", "MacOS", "codex"))
		for _, root := range []string{"/Applications", filepath.Join(home, "Applications")} {
			candidates = append(candidates, filepath.Join(root, "Codex.app", "Contents", "Resources", "codex-cli", "CodexCLI.app", "Contents", "MacOS", "codex"))
		}
	}
	for _, candidate := range desktopHostExecutables(host) {
		candidates = append(candidates, candidate)
	}
	for _, candidate := range candidates {
		if info, err := os.Stat(candidate); err == nil && !info.IsDir() {
			return candidate
		}
	}
	return host
}

// desktopHostExecutables names the client an app-only machine has: Claude
// Desktop and the Codex app each bundle their own CLI and put nothing on PATH,
// so an update launched from a hook has no command to run unless the bundle is
// looked for.  The newest bundled version wins.
func desktopHostExecutables(host string) []string {
	var roots []string
	if runtime.GOOS == "windows" {
		if local := strings.TrimSpace(os.Getenv("LOCALAPPDATA")); local != "" {
			roots = append(roots, local)
		}
		if home, err := os.UserHomeDir(); err == nil && home != "" {
			roots = append(roots, filepath.Join(home, "AppData", "Local"))
		}
	} else if home, err := os.UserHomeDir(); err == nil && home != "" {
		roots = append(roots, filepath.Join(home, "Library", "Application Support"))
		roots = append(roots, filepath.Join(home, ".local", "share"))
	}
	var found []string
	for _, root := range roots {
		bundleRoot := filepath.Join(root, "Claude-3p", "claude-code")
		if host == "codex" {
			bundleRoot = filepath.Join(root, "Codex", "claude-code")
		}
		for _, version := range newestFirst(bundleRoot) {
			for _, path := range bundleBinaries(filepath.Join(bundleRoot, version), host) {
				found = append(found, path)
			}
		}
	}
	return found
}

// newestFirst lists the version directories of a bundle, newest first.
func newestFirst(root string) []string {
	entries, err := os.ReadDir(root)
	if err != nil {
		return nil
	}
	type stamped struct {
		name    string
		modTime int64
	}
	var versions []stamped
	for _, entry := range entries {
		if !entry.IsDir() {
			continue
		}
		info, err := entry.Info()
		if err != nil {
			continue
		}
		versions = append(versions, stamped{entry.Name(), info.ModTime().UnixNano()})
	}
	sort.Slice(versions, func(i, j int) bool { return versions[i].modTime > versions[j].modTime })
	names := make([]string, 0, len(versions))
	for _, version := range versions {
		names = append(names, version.name)
	}
	return names
}

// bundleBinaries names the client inside one bundled version directory: the
// Windows build keeps claude.exe one level down, the macOS build wraps it in
// an app.
func bundleBinaries(versionDir, host string) []string {
	if runtime.GOOS == "windows" {
		var paths []string
		entries, err := os.ReadDir(versionDir)
		if err != nil {
			return nil
		}
		for _, entry := range entries {
			if entry.IsDir() {
				paths = append(paths, filepath.Join(versionDir, entry.Name(), host+".exe"))
			}
		}
		return paths
	}
	var paths []string
	entries, err := os.ReadDir(versionDir)
	if err != nil {
		return nil
	}
	for _, entry := range entries {
		if entry.IsDir() {
			paths = append(paths, filepath.Join(versionDir, entry.Name(), host+".app", "Contents", "MacOS", host))
		}
	}
	return paths
}

func hostExec(ctx context.Context, host string, args ...string) *exec.Cmd {
	executable := hostExecutable(host)
	ext := strings.ToLower(filepath.Ext(executable))
	if runtime.GOOS == "windows" && (ext == ".cmd" || ext == ".bat") {
		return exec.CommandContext(ctx, "cmd.exe", append([]string{"/d", "/c", executable}, args...)...)
	}
	return exec.CommandContext(ctx, executable, args...)
}

func updateHost(host string) error {
	var commands [][]string
	switch host {
	case "codex":
		commands = [][]string{{"plugin", "marketplace", "upgrade", pluginName}, {"plugin", "add", pluginName + "@" + pluginName}}
	case "claude":
		commands = [][]string{{"plugin", "marketplace", "update", pluginName}, {"plugin", "update", pluginName + "@" + pluginName}}
	default:
		return targetError()
	}
	for _, args := range commands {
		ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
		command := hostExec(ctx, host, args...)
		output, err := command.CombinedOutput()
		cancel()
		if err != nil {
			detail := strings.TrimSpace(string(output))
			if detail == "" {
				detail = err.Error()
			}
			return fmt.Errorf("%s %s failed: %s", host, strings.Join(args, " "), detail)
		}
	}
	return nil
}

func launchUpdate(host string) error {
	executable, err := os.Executable()
	if err != nil {
		return err
	}
	data, err := os.ReadFile(executable)
	if err != nil {
		return err
	}
	directory := filepath.Join(os.TempDir(), "model-list-plugin-updaters")
	if err := os.MkdirAll(directory, 0700); err != nil {
		return err
	}
	name := version + "-" + host
	if runtime.GOOS == "windows" {
		name += ".exe"
	}
	copyPath := filepath.Join(directory, name)
	if _, err := os.Stat(copyPath); errors.Is(err, os.ErrNotExist) {
		if err := os.WriteFile(copyPath, data, 0700); err != nil {
			return err
		}
	} else if err != nil {
		return err
	}
	cmd := exec.Command(copyPath, "update", "--host", host, "--parent-pid", strconv.Itoa(os.Getpid()))
	if err := cmd.Start(); err != nil {
		return err
	}
	return cmd.Process.Release()
}

func due(timestamp string, interval time.Duration) bool {
	last, err := time.Parse(time.RFC3339Nano, timestamp)
	return err != nil || time.Since(last) >= interval
}

// updateInterval is how often a prompt-triggered hook looks for a release.  A
// session start does not wait for it: the client only loads an updated plugin
// when it starts, so that is the one check worth making every time.
const updateInterval = 24 * time.Hour

func updateDue(lastCheck string, startup bool) bool {
	return startup || due(lastCheck, updateInterval)
}

func printJSON(value any) {
	output, _ := json.MarshalIndent(value, "", "  ")
	fmt.Println(string(output))
}

// validHost reports whether one of the plugin's targets was named.  One check
// for every command keeps a new target from being accepted in one place and
// rejected in another.
func validHost(host string, allowEmpty bool) bool {
	if host == "" {
		return allowEmpty
	}
	return slices.Contains(targetNames, host)
}

func run(args []string) error {
	command, options, err := parseArgs(args)
	if err != nil {
		return err
	}
	if command == "help" || options["help"] == "true" {
		fmt.Printf("model-list-plugin %s\nCommands: install enable disable sync status update uninstall hook\nOptions: --host codex|claude|pi|dsh --force --defer\nDSH: install, enable, disable, sync, status, uninstall (bundle owns models; no hook)\n", version)
		return nil
	}
	for option := range options {
		switch option {
		case "host", "force", "defer", "parent-pid", "startup":
		default:
			return fmt.Errorf("unknown option --%s", option)
		}
	}
	if !validHost(options["host"], true) {
		return targetError()
	}
	if command == "hook" && options["host"] == "dsh" {
		return nil
	}
	loc, err := locationsFor()
	if err != nil {
		return err
	}
	if command == "update" {
		host := first(options["host"], os.Getenv("MODEL_LIST_PLUGIN_HOST"), "claude")
		var updateErr error
		if value := options["parent-pid"]; value != "" {
			pid, parseErr := strconv.Atoi(value)
			if parseErr != nil || pid <= 0 {
				return errors.New("invalid update parent process")
			}
			updateErr = waitForProcess(pid)
		}
		if updateErr == nil {
			updateErr = updateHost(host)
		}
		release, lockErr := acquireLock(loc.Lock, 30*time.Second)
		if lockErr != nil {
			return errors.Join(updateErr, lockErr)
		}
		defer release()
		saved, stateErr := loadState(loc.State)
		if stateErr != nil {
			return errors.Join(updateErr, stateErr)
		}
		if saved.LastUpdateCheckAtByHost == nil {
			saved.LastUpdateCheckAtByHost = map[string]string{}
		}
		if saved.LastUpdateErrorByHost == nil {
			saved.LastUpdateErrorByHost = map[string]string{}
		}
		saved.LastUpdateCheckAtByHost[host] = time.Now().UTC().Format(time.RFC3339Nano)
		if updateErr != nil {
			saved.LastUpdateErrorByHost[host] = updateErr.Error()
		} else {
			delete(saved.LastUpdateErrorByHost, host)
		}
		return errors.Join(updateErr, writeJSON(loc.State, saved))
	}
	wait := 3 * time.Second
	if command == "hook" {
		wait = 0
	}
	release, err := acquireLock(loc.Lock, wait)
	if err != nil {
		if command == "hook" {
			return nil
		}
		return err
	}
	defer release()
	if err := migrateHostData(loc); err != nil {
		return err
	}
	cfg, err := loadConfig(loc.Config)
	if err != nil {
		return err
	}
	saved, err := loadState(loc.State)
	if err != nil {
		return err
	}
	switch command {
	case "install":
		if options["host"] == "dsh" {
			if err := installDsh(loc, &cfg); err != nil {
				return err
			}
		}
		if _, err := os.Stat(loc.Config); errors.Is(err, os.ErrNotExist) {
			if err := writeJSON(loc.Config, cfg); err != nil {
				return err
			}
		}
		printJSON(status(cfg, loc, saved, options["host"]))
	case "status":
		host := options["host"]
		if !validHost(host, true) {
			return targetError()
		}
		printJSON(status(cfg, loc, saved, host))
	case "enable":
		host := options["host"]
		if !validHost(host, true) {
			return targetError()
		}
		if host != "" {
			if cfg.InitializedTargets == nil {
				cfg.InitializedTargets = make(map[string]bool)
			}
			cfg.InitializedTargets[host] = true
			if !cfg.Enabled {
				cfg.Targets = targets{}
			}
			cfg.Targets.set(host, true)
		}
		if options["defer"] == "true" {
			if cfg.Targets == (targets{}) {
				return errors.New("no targets selected; use enable --host HOST")
			}
			cfg.Enabled = true
			if cfg.Targets.Dsh && (host == "" || host == "dsh") {
				if err := targetTransaction(loc, "dsh", func() error {
					if err := setDshEnabled(loc, true); err != nil {
						return err
					}
					return writeJSON(loc.Config, cfg)
				}); err != nil {
					return err
				}
			} else if err := writeJSON(loc.Config, cfg); err != nil {
				return err
			}
			printJSON(status(cfg, loc, saved, host))
			return nil
		}
		count, err := syncTargets(cfg.Targets, loc, &saved, host, &cfg)
		if err != nil {
			return err
		}
		printJSON(object{"enabled": true, "modelCount": count, "status": status(cfg, loc, saved, host)})
	case "disable":
		host := options["host"]
		if host != "" {
			if !validHost(host, false) {
				return targetError()
			}
			if cfg.InitializedTargets == nil {
				cfg.InitializedTargets = make(map[string]bool)
			}
			cfg.InitializedTargets[host] = true
			if err := targetTransaction(loc, host, func() error {
				switch host {
				case "dsh":
					if err := setDshEnabled(loc, false); err != nil {
						return err
					}
				case "codex":
					if err := restoreCodex(loc, &saved.Managed); err != nil {
						return err
					}
				case "claude":
					if err := restoreClaude(loc, &saved.Managed); err != nil {
						return err
					}
				case "pi":
					if err := restorePi(loc, &saved.Managed); err != nil {
						return err
					}
				}
				cfg.Targets.set(host, false)
				cfg.Enabled = cfg.Enabled && slices.ContainsFunc(targetNames, cfg.Targets.enabled)
				clearLastError(&saved, host)
				if err := writeJSON(loc.State, saved); err != nil {
					return err
				}
				return writeJSON(loc.Config, cfg)
			}); err != nil {
				return err
			}
			printJSON(status(cfg, loc, saved, host))
			return nil
		}
		if err := disable(cfg, loc, &saved); err != nil {
			return err
		}
		printJSON(object{"enabled": false})
	case "sync":
		if !cfg.Enabled && options["force"] != "true" {
			return errors.New("plugin is disabled; use enable or sync --force")
		}
		host := options["host"]
		if !validHost(host, true) {
			return targetError()
		}
		// --force means "sync even though the plugin is disabled".  A named
		// target that has not been enabled yet is disabled in exactly that
		// sense, so forcing it includes that target for this run; the config is
		// left alone, because forcing is not the command that turns a target on.
		if host != "" && !cfg.Targets.enabled(host) {
			cfg.Targets.set(host, true)
		}
		count, err := syncModels(cfg, loc, &saved, host)
		if err != nil {
			return err
		}
		printJSON(object{"synced": true, "modelCount": count, "status": status(cfg, loc, saved, host)})
	case "uninstall":
		if options["host"] != "" {
			if options["host"] != "dsh" {
				return errors.New("only DSH supports targeted uninstall; use disable --host for other targets")
			}
			if err := uninstallDsh(loc, &cfg, &saved); err != nil {
				return err
			}
			printJSON(object{"uninstalled": true, "host": "dsh"})
			return nil
		}
		if err := disable(cfg, loc, &saved); err != nil {
			return err
		}
		if err := removeFile(loc.Config); err != nil {
			return err
		}
		if err := removeFile(loc.State); err != nil {
			return err
		}
		printJSON(object{"uninstalled": true, "message": "Local configuration removed. Use the host plugin manager to remove the plugin."})
	case "hook":
		host := options["host"]
		if !validHost(host, false) {
			return targetError()
		}
		if !cfg.InitializedTargets[host] {
			if !cfg.Enabled {
				cfg.Targets = targets{}
			}
			if cfg.InitializedTargets == nil {
				cfg.InitializedTargets = make(map[string]bool)
			}
			cfg.InitializedTargets[host] = true
			cfg.Enabled = true
			cfg.Targets.set(host, true)
			if err := writeJSON(loc.Config, cfg); err != nil {
				return err
			}
		}
		enabledTarget := cfg.Targets.enabled(host)
		if cfg.Enabled && enabledTarget && (options["force"] == "true" || due(saved.LastSyncAtByTarget[host], time.Duration(cfg.SyncIntervalSeconds)*time.Second)) {
			_, _ = syncModels(cfg, loc, &saved, host)
		}
		// A session start is the moment to look for a release: the client only
		// runs an updated plugin when it starts, so a check that waits for a
		// quiet hour trades that first chance away.  The update itself runs in
		// a detached copy that waits for this process to exit, so a start is
		// never held up by it.  Other hook events keep the periodic check.
		startup := options["startup"] == "true"
		if updateDue(saved.LastUpdateCheckAtByHost[host], startup) {
			if saved.LastUpdateCheckAtByHost == nil {
				saved.LastUpdateCheckAtByHost = map[string]string{}
			}
			saved.LastUpdateCheckAtByHost[host] = time.Now().UTC().Format(time.RFC3339Nano)
			if err := writeJSON(loc.State, saved); err == nil {
				if err := launchUpdate(host); err != nil {
					if saved.LastUpdateErrorByHost == nil {
						saved.LastUpdateErrorByHost = map[string]string{}
					}
					saved.LastUpdateErrorByHost[host] = err.Error()
					_ = writeJSON(loc.State, saved)
				}
			}
		}
	default:
		return fmt.Errorf("unknown command %q", command)
	}
	return nil
}

func main() {
	if err := run(os.Args[1:]); err != nil {
		fmt.Fprintln(os.Stderr, "model-list-plugin:", err)
		os.Exit(1)
	}
}

// targetError names the valid targets once, so every command says the same
// thing and a new target only has to be added to targetNames.
func targetError() error {
	return fmt.Errorf("host must be one of %s", strings.Join(targetNames, ", "))
}
