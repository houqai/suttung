// Puts shaders together from single instructions, so that tests do not depend on what the compiler for HLSL makes.
// The format is described in d3d11TokenizedProgramFormat.hpp.
#include <cstdint>
#include <cstring>
#include <initializer_list>
#include <string>
#include <vector>

enum Op : uint32_t {
    ADD = 0, AND, BREAK, BREAKC, CASE = 6, CONTINUE, CONTINUEC, DEFAULT = 10, DISCARD = 13, DIV, DP2, DP3, DP4, ELSE, ENDIF = 21,
    ENDLOOP, ENDSWITCH, EQ, EXP, FRC, FTOI, FTOU, GE, IADD, IF, IEQ, IGE, ILT, IMAD, IMAX, IMIN, IMUL, INE, INEG, ISHL, ISHR,
    ITOF, LD = 45, LD_MS, LOG, LOOP, LT, MAD, MIN, MAX, CUSTOM_DATA, MOV, MOVC, MUL, NE, NOP, NOT, OR, RESINFO, RET, RETC,
    ROUND_NE, ROUND_NI, ROUND_PI, ROUND_Z, RSQ, SAMPLE, SAMPLE_C, SAMPLE_C_LZ, SAMPLE_L, SAMPLE_D, SAMPLE_B, SQRT, SWITCH,
    SINCOS, UDIV, ULT, UGE, UMUL, UMAD, UMAX, UMIN, USHR, UTOF, XOR,
    GATHER4 = 109, SAMPLE_INFO = 111, BUFINFO = 121, RCP = 129, F32TOF16, F16TOF32, UADDC, USUBB, COUNTBITS, FIRSTBIT_HI,
    FIRSTBIT_LO, FIRSTBIT_SHI, UBFE, IBFE, BFI, BFREV, SWAPC, LD_UAV = 163, STORE_UAV, LD_RAW, STORE_RAW, LD_STRUCTURED,
    STORE_STRUCTURED, ATOMIC_AND = 169, ATOMIC_OR, ATOMIC_XOR, ATOMIC_COMPARE, ATOMIC_IADD, ATOMIC_IMAX,
    ATOMIC_IMIN, ATOMIC_UMAX, ATOMIC_UMIN, ALLOC = 178, CONSUME, IMM_IADD, IMM_AND, IMM_OR, IMM_XOR,
    IMM_EXCHANGE, IMM_COMPARE, IMM_IMAX, IMM_IMIN, IMM_UMAX, IMM_UMIN, SYNC = 190,
    DADD, DMAX, DMIN, DMUL, DEQ, DGE, DLESS, DNE, DMOV, DMOVC, DTOF, FTOD, DDIV = 210, DFMA, DRCP, DTOI = 214, DTOU, ITOD, UTOD,
};
constexpr uint32_t SATURATE = 1 << 13, NONZERO = 1 << 18, GROUP_BARRIER = 3 << 11;
enum File : uint32_t {
    TEMP = 0, INPUTS, OUTPUT, INDEXABLE, IMMEDIATE, SAMPLER = 6, TEXTURE, CONSTANT, ICB, DEPTH = 12, NONE, STREAM = 16, UAV = 30, SHARED,
    THREAD, GROUP, THREAD_IN_GROUP, INDEX_IN_GROUP = 36,
};

struct Operand {
    std::vector<uint32_t> tokens;
    Operand operator-() const { return modified(1); }
    Operand abs() const { return modified(2); }
    Operand modified(uint32_t how) const {
        Operand o = *this;
        o.tokens[0] |= 1u << 31;
        o.tokens.insert(o.tokens.begin() + 1, 1 | how << 6);
        return o;
    }
};
inline uint32_t bits(float f) {
    uint32_t u;
    memcpy(&u, &f, 4);
    return u;
}
inline Operand imm(uint32_t x) { return {{0x4001, x}}; }
inline Operand imm(uint32_t x, uint32_t y, uint32_t z, uint32_t w) { return {{0x4002, x, y, z, w}}; }
inline Operand flt(float x) { return imm(bits(x)); }
inline Operand flt(float x, float y, float z, float w) { return imm(bits(x), bits(y), bits(z), bits(w)); }

inline int component(char c) { return strchr("xyzw", c) - "xyzw"; }
/// Written components, such as "xy".
inline uint32_t mask(const char *names) {
    uint32_t m = 0;
    for (; *names; names++) m |= 1 << component(*names);
    return 2 | m << 4;
}
/// One component or four, such as "x" or "xyzw".
inline uint32_t swizzle(const char *names) {
    if (!names[1]) return 2 | 2 << 2 | component(*names) << 4;
    uint32_t s = 0;
    for (int i = 0; i < 4; i++) s |= component(names[i]) << i * 2;
    return 2 | 1 << 2 | s << 4;
}
inline Operand operand(uint32_t selection, File file, std::initializer_list<uint32_t> index) {
    Operand o{{selection | file << 12 | (uint32_t)index.size() << 20}};
    o.tokens.insert(o.tokens.end(), index);
    return o;
}
inline Operand to(File file, uint32_t i, const char *m = "xyzw") { return operand(mask(m), file, {i}); }
inline Operand from(File file, uint32_t i, const char *s = "xyzw") { return operand(swizzle(s), file, {i}); }
inline Operand r(uint32_t i, const char *s = "xyzw") { return from(TEMP, i, s); }
inline Operand rw(uint32_t i, const char *m = "xyzw") { return to(TEMP, i, m); }
inline Operand cb(uint32_t slot, uint32_t i, const char *s = "xyzw") { return operand(swizzle(s), CONSTANT, {slot, i}); }
inline Operand none() { return {{NONE << 12}}; }
inline Operand sampler(uint32_t i) { return operand(0, SAMPLER, {i}); }
inline Operand bare(File file, const char *s) { return operand(swizzle(s), file, {}); }
/// A register whose number is that of another one plus `base`. `array` is for indexable registers.
inline Operand relative(File file, int array, uint32_t base, Operand index, const char *s = "xyzw", bool write = false) {
    uint32_t selection = write ? mask(s) : swizzle(s);
    Operand o;
    if (array >= 0) {
        o.tokens = {selection | file << 12 | 2 << 20 | 3 << 25, (uint32_t)array, base};
    } else {
        o.tokens = {selection | file << 12 | 1 << 20 | 3 << 22, base};
    }
    o.tokens.insert(o.tokens.end(), index.tokens.begin(), index.tokens.end());
    return o;
}

struct Signature {
    const char *name;
    uint32_t index, system, type, reg, mask; // type: 1 uint, 2 int, 3 float
};
enum Stage : uint32_t { PIXEL, VERTEX, GEOMETRY, COMPUTE = 5 };

struct Shader {
    Stage stage;
    std::vector<Signature> inputs, outputs;
    std::vector<uint32_t> code;
    uint32_t model = 0x50;

    Shader &op(uint32_t op, std::initializer_list<Operand> operands = {}, std::initializer_list<uint32_t> rest = {}) {
        size_t start = code.size();
        code.push_back(op);
        for (auto &o : operands) code.insert(code.end(), o.tokens.begin(), o.tokens.end());
        code.insert(code.end(), rest);
        code[start] |= (uint32_t)(code.size() - start) << 24;
        return *this;
    }
    Shader &temps(uint32_t n) { return op(104, {}, {n}); }
    Shader &threads(uint32_t x, uint32_t y, uint32_t z) { return op(155, {}, {x, y, z}); }
    Shader &constants(uint32_t slot, uint32_t size) { return op(89, {cb(slot, size)}); }
    Shader &dcl_sampler(uint32_t slot) { return op(90, {sampler(slot)}); }
    /// Dimensions: 1 buffer, 2 1D, 3 2D, 4 multisampled, 5 3D, 6 cube, 7 and 8 arrays. Types: 3 int, 4 uint, 5 float.
    Shader &texture(uint32_t slot, uint32_t dimension, uint32_t type = 5) {
        return op(88 | dimension << 11, {operand(0, TEXTURE, {slot})}, {type * 0x1111});
    }
    Shader &uav(uint32_t slot, uint32_t dimension, uint32_t type) {
        return op(156 | dimension << 11, {operand(0, UAV, {slot})}, {type * 0x1111});
    }
    Shader &raw_uav(uint32_t slot) { return op(157, {operand(0, UAV, {slot})}); }
    Shader &structured_uav(uint32_t slot, uint32_t stride) { return op(158, {operand(0, UAV, {slot})}, {stride}); }
    Shader &structured(uint32_t slot, uint32_t stride) { return op(162, {operand(0, TEXTURE, {slot})}, {stride}); }

    std::string build() const {
        auto word = [](std::string &s, uint32_t w) { s.append((char *)&w, 4); };
        auto signature = [&](const std::vector<Signature> &list) {
            std::string s, names;
            word(s, list.size()), word(s, 8);
            for (auto &e : list) {
                for (uint32_t w : {(uint32_t)(8 + list.size() * 24 + names.size()), e.index, e.system, e.type, e.reg, e.mask}) word(s, w);
                names += std::string(e.name) + '\0';
            }
            names.resize((names.size() + 3) & ~3);
            return s + names;
        };
        std::string body;
        word(body, stage << 16 | model), word(body, code.size() + 2);
        for (uint32_t w : code) word(body, w);
        std::string parts[3] = {signature(inputs), signature(outputs), body}, all;
        size_t size = 32 + 3 * 4;
        std::string head = "DXBC" + std::string(16, '\0');
        word(head, 1);
        for (int i = 0; i < 3; i++) {
            std::string part = i == 0 ? "ISGN" : i == 1 ? "OSGN" : "SHEX";
            word(part, parts[i].size());
            parts[i] = part + parts[i];
            size += parts[i].size();
        }
        word(head, size), word(head, 3);
        size_t at = 32 + 3 * 4;
        for (auto &p : parts) word(head, at), at += p.size(), all += p;
        return head + all;
    }
};
