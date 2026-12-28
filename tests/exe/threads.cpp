// The C++ standard library: threads, streams, containers. No exceptions yet.
#include <atomic>
#include <condition_variable>
#include <future>
#include <iomanip>
#include <iostream>
#include <map>
#include <mutex>
#include <sstream>
#include <string>
#include <thread>
#include <vector>

thread_local int local = 7;

int main() {
    std::mutex m;
    std::condition_variable cv;
    std::atomic<int> wrong{0};
    int n = 0;
    std::vector<std::thread> threads;
    for (int i = 0; i < 4; i++)
        threads.emplace_back([&, i] {
            wrong += local != 7;
            local = i;
            for (int k = 0; k < 1000; k++) {
                std::lock_guard<std::mutex> guard(m);
                n++;
            }
            wrong += local != i;
            cv.notify_one();
        });
    {
        std::unique_lock<std::mutex> lock(m);
        cv.wait(lock, [&] { return n == 4000; });
    }
    for (auto &t : threads) t.join();
    auto answer = std::async(std::launch::async, [] { return 6 * 7; });
    std::map<std::string, int> map{{"b", 2}, {"a", 1}};
    std::ostringstream text;
    for (auto &[k, v] : map) text << k << '=' << v << ' ';
    int parsed;
    std::istringstream("123") >> parsed;
    std::cout << n << ' ' << wrong << ' ' << answer.get() << ' ' << text.str() << std::fixed << std::setprecision(2)
              << 1.5 << ' ' << std::hex << 255 << ' ' << std::dec << parsed << std::endl;
}
