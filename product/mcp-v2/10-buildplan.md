# Build plan (one PR, ctest between phases)
1. E1 + E2 (read everything, roles, flags). ctest.
2. E3 writes. ctest.
3. E4 confirmations + E5 extras. ctest.
4. E6 UI; browser walk at 375/1280. ctest; then PR.
Gates: 0 new ctest failures; viewer/operator/admin/agent matrix test; injection test (malicious row text cannot trigger a confirm-free destructive call).
Flag: `mcp.members` default ON for self-host (no money/safety live; destructive paths gated by E4).
