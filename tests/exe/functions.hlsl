// A library with functions that the compiler did not inline.

GlobalRootSignature FunctionsRootSignature = { "UAV(u0)" };

RWStructuredBuffer<uint> output : register(u0);

[noinline]
uint add(uint a, uint b) {
    return a + b;
}

[noinline]
uint twice(uint x) {
    return add(x, x);
}

[noinline]
uint sum(uint x) {
    uint total = 0;
    while (x > 0) {
        total += x;
        x -= 1;
    }
    return total;
}

[shader("raygeneration")]
void rg_main() {
    output[0] = twice(sum(3));
}
