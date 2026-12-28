// C++ exceptions and file streams.
#include <cstdio>
#include <fstream>
#include <functional>
#include <future>
#include <iostream>
#include <sstream>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>
#include <windows.h>

static int failures;
#define CHECK(x) ((x) ? (void)0 : (void)(failures++, printf("FAIL line %d: %s\n", __LINE__, #x)))
#define NOINLINE __attribute__((noinline))

static std::string trace;
struct Guard {
    char name;
    ~Guard() { trace += name; }
};
struct Special : std::runtime_error {
    int value;
    explicit Special(int v) : std::runtime_error("special"), value(v) {}
};

static NOINLINE double deep(int n, double x) {
    Guard g{char('a' + n)};
    if (n == 0) throw Special(int(x));
    return deep(n - 1, x + 1) * 2;
}

static NOINLINE void basics() {
    trace.clear();
    double kept = 2.5;
    int value = 0;
    try {
        kept += deep(3, 10);
    } catch (const std::logic_error &) {
        CHECK(false);
    } catch (const std::runtime_error &e) {
        value = dynamic_cast<const Special &>(e).value;
        CHECK(std::string(e.what()) == "special");
    }
    CHECK(value == 13 && kept == 2.5 && trace == "abcd");

    trace.clear();
    try {
        Guard outer{'o'};
        try {
            Guard inner{'i'};
            throw 5;
        } catch (int n) {
            trace += '0' + n;
            throw; // the same one again
        }
    } catch (int n) {
        trace += '0' + n;
    }
    CHECK(trace == "i5o5");

    // Throwing and catching in a destructor while another exception is on its way.
    struct Nested {
        ~Nested() {
            try {
                throw std::string("inner");
            } catch (const std::string &s) {
                trace += s;
            }
        }
    };
    trace.clear();
    try {
        Nested n;
        throw 1L;
    } catch (long) {
        trace += "outer";
    }
    CHECK(trace == "innerouter");
}

static NOINLINE void library() {
    bool caught = false;
    try {
        CHECK(std::vector<int>(3).at(7));
    } catch (const std::out_of_range &) {
        caught = true;
    }
    CHECK(caught);
    try {
        (void)std::stoi("none");
        CHECK(false);
    } catch (const std::invalid_argument &) {
    }
    std::function<void()> f = [] { throw Special(3); };
    auto result = std::async(std::launch::async, f);
    try {
        result.get();
        CHECK(false);
    } catch (const Special &e) {
        CHECK(e.value == 3);
    }
}

static void on_threads() {
    std::vector<std::thread> list;
    std::vector<int> counts(8);
    for (int t = 0; t < 8; t++)
        list.emplace_back([t, &counts] {
            for (int i = 0; i < 500; i++) {
                try {
                    if (i % 2) throw i;
                    throw std::string(100, 'x');
                } catch (int n) {
                    counts[t] += n == i;
                } catch (const std::string &s) {
                    counts[t] += s.size() == 100;
                }
            }
        });
    for (auto &t : list) t.join();
    for (int n : counts) CHECK(n == 500);
}

static void files() {
    const char *name = "stream.txt";
    {
        std::ofstream out(name);
        out << "first line\n" << 42 << ' ' << 1.5 << "\nlast\n";
        CHECK(out.good());
    }
    {
        std::ifstream raw(name, std::ios::binary);
        std::stringstream all;
        all << raw.rdbuf();
        CHECK(all.str() == "first line\r\n42 1.5\r\nlast\r\n");
    }
    {
        std::ifstream in(name);
        std::string line, word;
        int n = 0;
        double d = 0;
        CHECK(std::getline(in, line) && line == "first line");
        in >> n >> d >> word;
        CHECK(n == 42 && d == 1.5 && word == "last");
        in.clear();
        in.seekg(12);
        in >> n;
        CHECK(n == 42);
    }
    {
        std::fstream both(name, std::ios::in | std::ios::out | std::ios::binary);
        both.seekp(0, std::ios::end);
        CHECK(both.tellp() == 26);
        both.seekp(0);
        both << "FIRST";
        both.seekg(0);
        std::string line;
        CHECK(std::getline(both, line) && line == "FIRST line\r");
    }
    {
        // Larger than any buffer, with line ends at all positions.
        std::ofstream out(name);
        for (int i = 0; i < 20000; i++) out << std::string(i % 7, 'q') << '\n';
        out.close();
        std::ifstream in(name);
        std::string line;
        int count = 0, bad = 0;
        while (std::getline(in, line)) bad += line != std::string(count++ % 7, 'q');
        CHECK(count == 20000 && bad == 0);
    }
    {
        std::ofstream(name, std::ios::app) << "more\n";
        std::ifstream in(name, std::ios::ate | std::ios::binary);
        CHECK(in.tellg() > 60000);
    }
    CHECK(std::remove(name) == 0);
    std::ifstream missing(name);
    CHECK(!missing.is_open());
    missing.exceptions(std::ios::goodbit);
    try {
        missing.exceptions(std::ios::failbit);
        CHECK(false);
    } catch (const std::ios_base::failure &) {
    }
}

int main(int argc, char **) {
    if (argc > 1) throw std::runtime_error("nobody catches this");
    for (int i = 0; i < 200; i++) basics();
    library();
    on_threads();
    files();
    std::cout << (failures ? "failed" : "done") << std::endl;
    return failures ? 1 : 42;
}
