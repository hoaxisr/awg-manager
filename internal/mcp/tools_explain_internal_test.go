package mcp

import "testing"

// TestExplainNoteDoesNotInventAWinner — приоритет правил решает роутер.
// Заявить победителя значило бы уверенно назвать туннель, через который
// трафик может и не пойти.
func TestExplainNoteDoesNotInventAWinner(t *testing.T) {
	empty := explainOut{}
	if note := explainNote(&empty, false); !contains(note, "default connection") || !contains(note, "does not know") {
		t.Errorf("note = %q, want the default connection mentioned without naming it", note)
	}

	device := explainOut{ClientRoute: &ClientRoute{ClientIP: "192.168.1.20", TunnelID: "tn-2", Enabled: true}}
	note := explainNote(&device, false)
	if !contains(note, "192.168.1.20") || !contains(note, "tn-2") {
		t.Errorf("note = %q, want the device route named", note)
	}
	if !contains(note, "does not know") {
		t.Errorf("note = %q, want it to stop short of naming a winner", note)
	}
}

func contains(haystack, needle string) bool {
	return len(haystack) >= len(needle) && (haystack == needle || indexOf(haystack, needle) >= 0)
}

func indexOf(haystack, needle string) int {
	for i := 0; i+len(needle) <= len(haystack); i++ {
		if haystack[i:i+len(needle)] == needle {
			return i
		}
	}
	return -1
}
