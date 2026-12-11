package router

import "testing"

func TestFlatAddressOrRuleIndexes_TolerantParsing(t *testing.T) {
	raw := []byte(`{"route":{"rules":[
	  {"protocol":["dns"],"outbound":"direct"},
	  {"rule_set":["geosite-x"],"ip_cidr":["1.2.3.0/24"],"outbound":"vpn"},
	  {"port":["50000:50100"],"outbound":"direct"},
	  {"rule_set":["geosite-y"],"domain_suffix":["a.com"],"outbound":"vpn"}
	]}}`)
	got := FlatAddressOrRuleIndexes(raw)
	want := []int{1, 3}
	if len(got) != len(want) {
		t.Fatalf("FlatAddressOrRuleIndexes = %v, want %v", got, want)
	}
	for i := range want {
		if got[i] != want[i] {
			t.Fatalf("FlatAddressOrRuleIndexes = %v, want %v", got, want)
		}
	}

	if idx := FlatAddressOrRuleIndexes([]byte(`{"route":{"rules":"мусор"}}`)); idx != nil {
		t.Errorf("битые правила: %v, want nil", idx)
	}
}
