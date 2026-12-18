package main

import (
	"context"
	"fmt"

	"github.com/hoaxisr/awg-manager/internal/downloader"
	"github.com/hoaxisr/awg-manager/internal/singbox/installer"
	"github.com/hoaxisr/awg-manager/internal/sys/appver"
)

type installerDownloaderAdapter struct {
	svc *downloader.Service
}

func (a *installerDownloaderAdapter) PartialBytes(path, sha string, total int64) int64 {
	return downloader.PartialBytes(path, "singbox-binary", sha, total)
}

func (a *installerDownloaderAdapter) DownloadFile(ctx context.Context, req installer.DownloadFileRequest) (installer.DownloadFileResult, error) {
	if a == nil || a.svc == nil {
		return installer.DownloadFileResult{}, fmt.Errorf("downloader service is not configured")
	}

	var resume *downloader.ResumePolicy
	if req.ExpectedSHA256 != "" {
		resume = &downloader.ResumePolicy{ExpectedSHA256: req.ExpectedSHA256, ExpectedSize: req.ExpectedSize, OnWait: req.OnRetry, CheckSpace: req.CheckSpace}
	}
	res, err := a.svc.DownloadFile(ctx, downloader.FileRequest{
		Resume: resume,
		Request: downloader.Request{
			Purpose:   "singbox-binary",
			UserAgent: appver.UA(),
			URL:       req.URL,
			Timeout:   req.Timeout,
		},
		// Intentional: req.DestPath is already "<binary>.tmp" from installer.
		// We keep temp == dest here, and activation of live binary is done
		// separately in Installer.Activate().
		DestPath:     req.DestPath,
		TempPath:     req.DestPath,
		MaxFileBytes: req.MaxFileBytes,
		Mode:         req.Mode,
		// Intentional: do not atomically move to final binary here.
		// Installer.Activate() performs chmod + final atomic rename.
		Atomic:   false,
		Progress: req.Progress,
	})
	if err != nil {
		return installer.DownloadFileResult{}, err
	}
	return installer.DownloadFileResult{
		Path: res.Path,
		Size: res.Size,
	}, nil
}

func (a *installerDownloaderAdapter) DiscardStale(path, sha string, total int64) error {
	return downloader.DiscardStale(path, "singbox-binary", sha, total)
}
func (a *installerDownloaderAdapter) HasStale(path, sha string, total int64) bool {
	return downloader.HasStale(path, "singbox-binary", sha, total)
}
