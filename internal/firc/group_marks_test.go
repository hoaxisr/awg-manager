package firc

import (
	"context"
	"net/http"
	"net/http/httptest"
	"testing"
)

func TestClientGetGroupMarks(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/api/v1/groups" {
			http.NotFound(w, r)
			return
		}
		_, _ = w.Write([]byte(`{"groups":[{"id":"a1","name":"YouTube","mark":1074069504},{"id":"b2","name":"","mark":1074135040},{"id":"c3","name":"off"}]}`))
	}))
	defer srv.Close()
	marks, err := NewHTTPClient(srv.URL, srv.Client()).GetGroupMarks(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if len(marks) != 2 || marks[0x40050000] != "YouTube" || marks[0x40060000] != "b2" {
		t.Errorf("marks = %v", marks)
	}
}
