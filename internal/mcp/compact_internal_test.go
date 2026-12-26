package mcp

import (
	"encoding/json"
	"strings"
	"testing"

	"github.com/modelcontextprotocol/go-sdk/mcp"
)

// Сессия без initialize — это протокол 2026-07-28: рукопожатия в нём нет,
// а resultType обязателен (#1456).
func TestTextResult_ResultTypeWithoutInitialize(t *testing.T) {
	raw, err := json.Marshal(textResult(&mcp.ServerSession{}, "ok"))
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(raw), `"resultType":"complete"`) {
		t.Fatalf("ответ без resultType: %s", raw)
	}
}
