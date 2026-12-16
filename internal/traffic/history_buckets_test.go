package traffic

import (
	"testing"
	"time"
)

func histWith(id string, pts ...Point) *History {
	h := &History{tunnels: map[string]*tunnelHistory{}, stopCh: make(chan struct{})}
	h.tunnels[id] = &tunnelHistory{points: pts}
	return h
}

func sumRx(bs []Bucket) (s int64) {
	for _, b := range bs {
		s += b.RxBytes
	}
	return s
}

func TestBucketsAlignedAndSized(t *testing.T) {
	now := time.Unix(1_000_007, 0)
	bs := histWith("a").Buckets("a", now, 10*time.Second, 18)
	if len(bs) != 18 {
		t.Fatalf("len = %d, want 18", len(bs))
	}
	for i, b := range bs {
		if b.Start%10 != 0 {
			t.Fatalf("bucket %d start %d not aligned", i, b.Start)
		}
		if i > 0 && b.Start-bs[i-1].Start != 10 {
			t.Fatalf("bucket %d not consecutive", i)
		}
	}
	if last := bs[17]; last.Start > now.Unix() || last.Start+10 <= now.Unix() {
		t.Fatalf("last bucket %d does not contain now", last.Start)
	}
}

func TestBucketsLateTunnelOnlyAtEnd(t *testing.T) {
	now := time.Unix(1_000_050, 0) // последний интервал [1000020, 1000080)
	h := histWith("a",
		Point{Timestamp: 1_000_020},
		Point{Timestamp: 1_000_030, RxRate: 100},
		Point{Timestamp: 1_000_040, RxRate: 100},
	)
	bs := h.Buckets("a", now, time.Minute, 60)
	for i, b := range bs[:59] {
		if b.RxBytes != 0 {
			t.Fatalf("bucket %d = %d, want 0", i, b.RxBytes)
		}
	}
	if bs[59].RxBytes != 2000 {
		t.Fatalf("last = %d, want 2000", bs[59].RxBytes)
	}
}

func TestBucketsSparsePointsSpreadNoDoubleCount(t *testing.T) {
	now := time.Unix(1_000_150, 0) // окно [999980, 1000160)
	pts := []Point{{Timestamp: 1_000_020}, {Timestamp: 1_000_080, RxRate: 10}, {Timestamp: 1_000_140, RxRate: 20}}
	bs := histWith("a", pts...).Buckets("a", now, 10*time.Second, 18)
	if got, want := sumRx(bs), int64(10*60+20*60); got != want {
		t.Fatalf("sum = %d, want %d", got, want)
	}
	// 60 с при 10 байт/с размазаны по шести 10-секундным интервалам, а не в один.
	nonzero := 0
	for _, b := range bs {
		if b.RxBytes == 100 {
			nonzero++
		}
	}
	if nonzero != 6 {
		t.Fatalf("buckets with 100 B = %d, want 6 (%+v)", nonzero, bs)
	}
}

func TestBucketsFirstPointNoVolumeAndClippedToWindow(t *testing.T) {
	now := time.Unix(1_000_020, 0)
	// Единственная точка — без предшественника объёма не даёт.
	if s := sumRx(histWith("a", Point{Timestamp: 1_000_010, RxRate: 999}).Buckets("a", now, 10*time.Second, 3)); s != 0 {
		t.Fatalf("lone point volume = %d, want 0", s)
	}
	// Предшественник за окном: в окно попадает только часть отрезка.
	h := histWith("a", Point{Timestamp: 999_000}, Point{Timestamp: 1_000_010, RxRate: 1})
	bs := h.Buckets("a", now, 10*time.Second, 3) // окно [1000000, 1000030)
	if s := sumRx(bs); s != 10 {
		t.Fatalf("clipped volume = %d, want 10", s)
	}
}

func TestBucketsUnknownTunnelZeros(t *testing.T) {
	bs := histWith("a").Buckets("nope", time.Unix(1_000_000, 0), time.Minute, 60)
	if len(bs) != 60 || sumRx(bs) != 0 {
		t.Fatalf("len=%d sum=%d", len(bs), sumRx(bs))
	}
}

// Сброс счётчика (перезапуск туннеля): скорость следующей точки посчитана от
// момента сброса — объём не должен растягиваться на простой до сброса.
func TestBucketsCounterResetNoPhantomVolume(t *testing.T) {
	h := &History{tunnels: map[string]*tunnelHistory{}, stopCh: make(chan struct{})}
	h.tunnels["a"] = &tunnelHistory{points: []Point{{Timestamp: 1_000_000}}, lastRx: 5_000, lastTx: 5_000, lastTime: 1_000_000}
	// 30 минут простоя, затем сброс и 10 с по 100 байт/с.
	h.feedAt("a", 1_001_800, 0, 0)
	h.feedAt("a", 1_001_810, 1_000, 0)
	bs := h.Buckets("a", time.Unix(1_001_815, 0), time.Minute, 60)
	if s := sumRx(bs); s != 1_000 {
		t.Fatalf("volume = %d, want 1000 (no phantom over the outage)", s)
	}
}
