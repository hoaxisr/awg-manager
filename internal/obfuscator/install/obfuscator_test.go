package install

import (
	"context"
	"testing"
)

func TestObfSubsystems_SingleBinary(t *testing.T) {
	s := New(Deps{Arch: "mipsel-3.4"})
	for _, name := range []string{"obf-phobos", "obf-clusterm"} {
		sub, ok := s.subs[name]
		if !ok {
			t.Fatalf("%s: подсистемы нет", name)
		}
		if sub.spec == nil {
			t.Fatalf("%s: нет пина для арки", name)
		}
		if sub.bin != "/opt/bin/awgm-wg-obfuscator-"+name[len("obf-"):] {
			t.Fatalf("%s: bin %s", name, sub.bin)
		}
	}
}

func TestEnsureInstalled_UnknownSubsystem(t *testing.T) {
	if _, err := New(Deps{Arch: "mipsel-3.4"}).EnsureInstalled(context.Background(), "nope"); err == nil {
		t.Fatal("expected error")
	}
}

func TestEnsureInstalled_NoPinForArch(t *testing.T) {
	if _, err := New(Deps{Arch: "nope"}).EnsureInstalled(context.Background(), "obf-phobos"); err == nil {
		t.Fatal("expected error")
	}
}

func TestEmbeddedBinaries_PinsComplete(t *testing.T) {
	for name, table := range map[string]map[string]BinarySpec{
		ObfPhobosPinnedVersion:   ObfPhobosEmbeddedBinaries,
		ObfClusterMPinnedVersion: ObfClusterMEmbeddedBinaries,
	} {
		for _, arch := range []string{"aarch64-3.10", "mipsel-3.4", "mips-3.4"} {
			sp, ok := table[arch]
			if !ok {
				t.Errorf("%s/%s: нет секции", name, arch)
				continue
			}
			if sp.URL == "" || sp.Version != name || len(sp.SHA256) != 64 || sp.Size <= 0 {
				t.Errorf("%s/%s: неполный пин: %+v", name, arch, sp)
			}
		}
	}
}
