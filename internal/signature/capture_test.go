package signature

import "testing"

// QUIC Initial захвата обязан лезть в один пакет: с ключом X25519MLKEM768
// (дефолт crypto/tls с Go 1.24) ClientHello раздувался до ~1.5 КБ, пакет
// превышал MTU и сервер не отвечал (#1432).
func TestBuildQUICInitial_FitsMinimumDatagram(t *testing.T) {
	pkt, err := buildQUICInitial("ya.ru")
	if err != nil {
		t.Fatal(err)
	}
	if len(pkt) != 1200 {
		t.Fatalf("QUIC Initial = %d байт, want 1200", len(pkt))
	}
}
