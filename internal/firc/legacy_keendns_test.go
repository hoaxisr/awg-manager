package firc

import (
	"slices"
	"testing"
)

// Группа прежнего KeenDNS при сверке снимается, прочие группы остаются как были.
func TestSyncGroupsWithExt_DropsLegacyKeenDNSGroup(t *testing.T) {
	user := Group{
		ID:        "aa11bb22",
		Name:      "User",
		Interface: GroupInterface{"eth3", "tunvless0"},
		Enable:    true,
		Check:     &GroupCheck{Mode: "none"},
	}
	groups := []Group{
		{ID: KeenDNSGroupID, Name: "KeenDNS", Interface: GroupInterface{"tunvless0"}, Enable: true},
		user,
	}

	got, changed, _ := syncGroupsWithExtWithWG(groups, ExtConfig{}, nil, false, nil, defaultPoolSubnets, nil)
	if !changed {
		t.Fatal("dropping the legacy KeenDNS group must report changed=true")
	}
	if len(got) != 1 || got[0].ID != user.ID || got[0].Name != user.Name ||
		!slices.Equal(got[0].Interface, user.Interface) || !groupCheckEqual(got[0].Check, user.Check) {
		t.Fatalf("groups = %+v, want only %+v", got, user)
	}

	if _, again, _ := syncGroupsWithExtWithWG(got, ExtConfig{}, nil, false, nil, defaultPoolSubnets, nil); again {
		t.Fatal("second pass without the legacy group must report no change")
	}
}
