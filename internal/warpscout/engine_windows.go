//go:build windows

package warpscout

import (
	"os"
	"os/exec"
)

func terminate(p *os.Process) error {
	if p == nil {
		return nil
	}
	return p.Kill()
}

func setMasqueCmdAttr(_ *exec.Cmd) {}

func terminateMasqueProcess(p *os.Process) error {
	return terminate(p)
}

func killMasqueProcess(p *os.Process) error {
	return terminate(p)
}
