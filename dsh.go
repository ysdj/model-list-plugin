package main

// The DSH bundle owns all models and schedules. The CLI asks the DSH package
// manager to install/remove it and only writes its own small control document.
// Never snapshot or replace the shared profile patch, even during rollback.
import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"
)

const dshBundle = "dsh-model-list-sync"
const dshSource = "github:ysdj/model-list-plugin#path:plugins/model-list-plugin/dsh"

type dshControl struct {
	Enabled     bool   `json:"enabled"`
	RequestedAt string `json:"requestedAt,omitempty"`
}

// Only decode the fields we report. CLI diagnostics never echo subprocess
// output, arbitrary error strings, provider URLs or raw profile data.
type dshReport struct {
	Writer    string   `json:"writer"`
	Profile   string   `json:"profile"`
	At        string   `json:"at"`
	RequestAt string   `json:"requestAt"`
	Changed   bool     `json:"changed"`
	Error     string   `json:"error"`
	Skipped   string   `json:"skipped"`
	Failures  []string `json:"failures"`
	Suspect   []string `json:"suspect"`
	Routes    []struct {
		Total int `json:"total"`
	} `json:"routes"`
}

func (r dshReport) result() (int, error) {
	var total int
	for _, route := range r.Routes {
		total += route.Total
	}
	switch {
	case r.Error != "":
		return 0, errors.New("DSH settings read or write failed")
	case len(r.Suspect) > 0:
		return 0, errors.New("DSH rejected a suspicious drop in model count")
	case len(r.Failures) > 0:
		return total, fmt.Errorf("DSH listing failed for %d route(s); successful routes may have changed", len(r.Failures))
	case r.Skipped != "" || len(r.Routes) == 0:
		return 0, errors.New("no eligible DSH provider routes")
	}
	return total, nil
}

func dshInstallation(loc locations) (installed, selected bool, err error) {
	var manifest struct {
		Dependencies map[string]string `json:"dependencies"`
		Dsh          struct {
			Profile struct {
				Bundles []string `json:"bundles"`
			} `json:"profile"`
		} `json:"dsh"`
	}
	if loc.DshManifest == "" {
		return false, false, nil
	}
	if err := readJSON(loc.DshManifest, &manifest); err != nil {
		return false, false, errors.New("cannot read DSH profile manifest")
	}
	_, installed = manifest.Dependencies[dshBundle]
	return installed, slices.Contains(manifest.Dsh.Profile.Bundles, dshBundle), nil
}

func dshGate(loc locations) (dshControl, error) {
	gate := dshControl{Enabled: true} // no control file: a standalone bundle
	if err := readJSON(loc.DshControl, &gate); err != nil {
		return dshControl{}, errors.New("invalid DSH control file")
	}
	return gate, nil
}

func dshStatus(loc locations) object {
	installed, selected, err := dshInstallation(loc)
	out := object{"profile": loc.DshProfile, "bundle": dshBundle, "installed": installed, "selected": selected, "writer": "none", "writerBasis": "not-selected", "runtime": "unknown", "goWritesModels": false}
	if err != nil {
		out["error"] = err.Error()
		return out
	}
	if !installed || !selected {
		return out
	}
	gate, err := dshGate(loc)
	if err != nil {
		out["error"] = err.Error()
		return out
	}
	out["paused"] = !gate.Enabled
	if gate.Enabled {
		out["writer"] = dshBundle
		out["writerBasis"] = "configured"
	} else {
		out["writerBasis"] = "paused-by-cli"
	}
	var report dshReport
	if err := readJSON(loc.DshStatus, &report); err != nil {
		out["error"] = "cannot read DSH sync status"
	} else if report.Profile == loc.DshProfile && report.Writer == dshBundle {
		out["lastPass"], out["changed"] = report.At, report.Changed
		total, err := report.result()
		if err != nil {
			out["lastPassError"] = err.Error()
		} else {
			out["modelCount"] = total
		}
	}
	return out
}

func dshReady(loc locations) error {
	installed, selected, err := dshInstallation(loc)
	if err != nil {
		return err
	}
	if !installed {
		return errors.New("DSH bundle missing; run install --host dsh")
	}
	if !selected {
		return errors.New("enable dsh-model-list-sync in DSH Plugins first")
	}
	return nil
}

func setDshEnabled(loc locations, enabled bool) error {
	if enabled {
		if err := dshReady(loc); err != nil {
			return err
		}
	}
	return writeJSON(loc.DshControl, dshControl{Enabled: enabled})
}

func enableDshSync(loc locations) (int, error) {
	if err := setDshEnabled(loc, true); err != nil {
		return 0, err
	}
	return requestDshSync(loc)
}

func requestDshSync(loc locations) (int, error) {
	if err := dshReady(loc); err != nil {
		return 0, err
	}
	control, err := dshGate(loc)
	if err != nil {
		return 0, err
	}
	if !control.Enabled {
		return 0, errors.New("DSH sync is paused; run enable --host dsh")
	}
	control.RequestedAt = time.Now().UTC().Format(time.RFC3339Nano)
	if err := writeJSON(loc.DshControl, control); err != nil {
		return 0, err
	}
	// The default listing timeout is 20 s. An old report or a timer pass is
	// not an acknowledgement. The enclosing target transaction restores the
	// control document on any failure, including a stopped or disabled host.
	timer := time.NewTimer(25 * time.Second)
	defer timer.Stop()
	tick := time.NewTicker(100 * time.Millisecond)
	defer tick.Stop()
	for {
		select {
		case <-timer.C:
			return 0, errors.New("DSH did not acknowledge the request; check the running profile and plugin switch")
		case <-tick.C:
			var report dshReport
			if readJSON(loc.DshStatus, &report) == nil && report.RequestAt == control.RequestedAt && report.Writer == dshBundle && report.Profile == loc.DshProfile {
				return report.result()
			}
		}
	}
}

func dshInstallSpec() (string, error) {
	dir := os.Getenv("MODEL_LIST_PLUGIN_DSH_BUNDLE")
	if dir == "" {
		// Shipped binaries live in bin/, next to the self-contained dsh/ package.
		exe, err := os.Executable()
		if err != nil {
			return "", err
		}
		dir = filepath.Join(filepath.Dir(exe), "..", "dsh")
		if _, err := os.Stat(filepath.Join(dir, "package.json")); errors.Is(err, os.ErrNotExist) {
			return dshSource, nil
		}
	}
	var pkg struct {
		Name string `json:"name"`
	}
	if !filepath.IsAbs(dir) || strings.ContainsAny(dir, `&|<>^%!?"`+"\r\n") || readJSON(filepath.Join(dir, "package.json"), &pkg) != nil || pkg.Name != dshBundle {
		return "", errors.New("expected an absolute dsh-model-list-sync package directory")
	}
	return dir, nil
}

func dshPackage(loc locations, install bool) error {
	installed, selected, err := dshInstallation(loc)
	if err != nil {
		return err
	}
	if installed == install {
		if install && !selected {
			return dshReady(loc)
		}
		return nil
	}
	action, spec := "remove", dshBundle
	if install {
		action = "add"
		spec, err = dshInstallSpec()
		if err != nil {
			return err
		}
	}
	ctx, cancel := context.WithTimeout(context.Background(), 90*time.Second)
	defer cancel()
	if err := hostExec(ctx, "dsh", "plugin", "--profile", loc.DshProfile, action, spec).Run(); err != nil {
		return fmt.Errorf("dsh plugin %s failed; check the DSH CLI and profile", action)
	}
	installed, selected, err = dshInstallation(loc)
	if err != nil || installed != install || selected != install {
		return errors.New("DSH did not confirm bundle selection; check DSH Plugins")
	}
	return nil
}

// A fresh add selects the bundle and its startup pass bootstraps the list.
// Repeating install must not silently undo a previous pause.
func installDsh(loc locations, cfg *config) error {
	return targetTransaction(loc, "dsh", func() error {
		gate, err := dshGate(loc)
		if err != nil {
			return err
		}
		if cfg.InitializedTargets == nil {
			cfg.InitializedTargets = map[string]bool{}
		}
		cfg.InitializedTargets["dsh"] = true
		if !cfg.Enabled && gate.Enabled {
			cfg.Targets = targets{}
		}
		cfg.Targets.Dsh = gate.Enabled
		cfg.Enabled = cfg.Enabled || gate.Enabled
		if err := writeJSON(loc.Config, cfg); err != nil {
			return err
		}
		return dshPackage(loc, true)
	})
}

func uninstallDsh(loc locations, cfg *config, saved *state) error {
	return targetTransaction(loc, "dsh", func() error {
		cfg.Targets.Dsh = false
		cfg.Enabled = cfg.Enabled && slices.ContainsFunc(targetNames, cfg.Targets.enabled)
		delete(cfg.InitializedTargets, "dsh")
		delete(saved.LastSyncAtByTarget, "dsh")
		clearLastError(saved, "dsh")
		if err := writeJSON(loc.Config, cfg); err != nil {
			return err
		}
		if err := writeJSON(loc.State, saved); err != nil {
			return err
		}
		if err := setDshEnabled(loc, false); err != nil {
			return err
		}
		if err := dshPackage(loc, false); err != nil {
			return err
		}
		return removeFile(loc.DshControl)
	})
}
