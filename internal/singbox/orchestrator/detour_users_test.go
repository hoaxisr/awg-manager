package orchestrator

import (
	"slices"
	"testing"
)

func TestDetourUsers_AllCopies(t *testing.T) {
	o, dir := newTestOrch(t)
	registerAll(t, o)
	writeRel(t, dir, "10-tunnels.json", `{"outbounds":[{"tag":"A","detour":"nl"},{"tag":"B","detour":"de"},{"tag":"nl2","server":"nl"}]}`)
	writeRel(t, dir, "disabled/13-subscriptions.json", `{"outbounds":[{"tag":"sub-1-x","detour":"nl"}]}`)
	writeRel(t, dir, "pending/20-router.json", `{"endpoints":[{"tag":"ep","detour":"nl"}],"outbounds":[{"tag":"g","outbounds":["nl"]}]}`)
	// DNS-сервер самого выхода каскадом не считается.
	writeRel(t, dir, "15-awg.json", `{"outbounds":[{"tag":"nl"}],"dns":{"servers":[{"tag":"dns-nl","detour":"nl"}]}}`)
	writeRel(t, dir, "pending/90-user.json", `{"nl" broken`)
	// Свой же outbound удаляемого набора его не держит.
	if got, err := o.DetourUsers([]string{"de", "B"}); err != nil || len(got) != 0 {
		t.Fatalf("own user: %v %v", got, err)
	}
	got, err := o.DetourUsers([]string{"nl", ""})
	if want := []string{"90-user.json", "A", "ep", "sub-1-x"}; err != nil || !slices.Equal(got, want) {
		t.Fatalf("got %v %v, want %v", got, err, want)
	}
}
