package backup

import (
	"errors"
	"os"
	"os/exec"
	"testing"
)

func TestOperationSurvivesParentClose(t *testing.T) {
	dir := t.TempDir()
	lock, e := LockOperation(dir)
	if e != nil {
		t.Fatal(e)
	}
	c := exec.Command("sh", "-c", "read x || exit 0")
	c.ExtraFiles = []*os.File{lock}
	in, e := c.StdinPipe()
	if e != nil {
		t.Fatal(e)
	}
	if e = c.Start(); e != nil {
		t.Fatal(e)
	}
	lock.Close()
	_, busy := LockOperation(dir)
	in.Close()
	if e = c.Wait(); e != nil {
		t.Fatal(e)
	}
	if !errors.Is(busy, ErrOperationBusy) {
		t.Fatal(busy)
	}
	again, e := LockOperation(dir)
	if e != nil {
		t.Fatal(e)
	}
	again.Close()
}
