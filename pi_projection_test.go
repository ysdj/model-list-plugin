package main

import (
	"encoding/json"
	"slices"
	"testing"
)

func TestPiRouteImageInput(t *testing.T) {
	const pro = "gpt-6.3-astra(pro)"
	const kiro = "claude-opus-5-5(awsq/kiro)"
	vision := []string{"text", "image"}
	textOnly := []string{"text"}
	cache := publicCache{}
	cache.Catalogs[0] = map[string]model{
		"gpt-6.3-astra":       {ID: "gpt-6.3-astra", Inputs: vision, Window: 500000, Efforts: []string{"high"}},
		"gpt-6.3-astra(lite)": {ID: "gpt-6.3-astra(lite)", Inputs: textOnly},
		"limited":             {ID: "limited", Inputs: vision},
		"generator":           {ID: "generator", Inputs: vision, NonChat: true},
	}
	models := fillPiCapabilities([]model{
		{ID: pro}, // Only the public catalog lists the base.
		{ID: kiro},
		{ID: "claude-opus-5-5", Inputs: vision}, // Listed after its route.
		{ID: "gpt-6.3-astra(no-image)", Inputs: textOnly},
		{ID: "gpt-6.3-astra(lite)"},
		{ID: "gpt-6.3-astra(pro)-other"},
		{ID: "limited", Inputs: textOnly},
		{ID: "limited(route)"},
		{ID: "limited(manual)"},
		{ID: "generator(route)"},
		{ID: "unknown(route)"},
	}, cache)
	if models[0].Window != 0 || models[0].Efforts != nil {
		t.Fatalf("route inherited unrelated base metadata: %+v", models[0])
	}
	previous := map[string]json.RawMessage{
		kiro:              json.RawMessage(`{"input":["text"]}`),
		"limited(manual)": json.RawMessage(`{"input":["text","image"]}`),
	}
	for _, item := range piModelEntries(models, "openai-responses", previous) {
		entry := asObject(item)
		id := text(entry["id"])
		wantImage := id == pro || id == kiro || id == "claude-opus-5-5" || id == "limited(manual)"
		if input := entry["input"].([]any); slices.Contains(input, "image") != wantImage {
			t.Errorf("%s input = %v, want image = %t", id, input, wantImage)
		}
	}
}
