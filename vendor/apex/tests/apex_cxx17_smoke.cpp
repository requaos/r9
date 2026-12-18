/*
 * APEX C++17 STL smoke for r9.
 *
 * Built with -fno-exceptions -fno-rtti against libc++ headers and
 * statically linked with libc++.a + libc++abi.a +
 * libclang_rt.builtins.a + libapex.a.  Exercises the C++17 surface
 * Stage-0 LLVM/LLD needs: vector, string, unordered_map, sort,
 * unique_ptr, aligned allocations and posix_memalign, all over APEX's
 * freestanding C runtime (no mmap, no threads, no new syscall).
 */
#include <algorithm>
#include <cerrno>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <string>
#include <unordered_map>
#include <vector>

struct AlignedRecord {
	alignas(64) unsigned char bytes[64];
	int value;
};

static int failures;

#define CHECK(cond) \
	do { \
		if (!(cond)) { \
			std::fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
			failures++; \
		} \
	} while (0)

static void vector_smoke()
{
	std::vector<int> values;

	for (int i = 0; i < 64; i++)
		values.push_back((i * 37) % 64);
	values.reserve(128);
	for (int i = 0; i < 32; i++)
		values.push_back(i * 2);
	CHECK(values.size() == 96);
	CHECK(values.capacity() >= 128);

	std::vector<int> copy(values);
	CHECK(copy == values);
	copy.erase(copy.begin() + 10, copy.begin() + 20);
	CHECK(copy.size() == 86);
	std::printf("apex-cxx17: vector ok\n");
}

static void string_smoke()
{
	std::string text = "apex";
	text += "-cxx17";
	text.append(" stl");
	CHECK(text == "apex-cxx17 stl");
	CHECK(text.size() == 14);
	CHECK(text.find("cxx17") == 5);
	CHECK(text.substr(0, 4) == "apex");
	std::string number = std::to_string(12345);
	CHECK(number == "12345");
	CHECK(std::stoi("42") == 42);
	CHECK(std::stod("2.5") == 2.5);
	std::printf("apex-cxx17: string ok\n");
}

static void unordered_map_smoke()
{
	std::unordered_map<std::string, int> counts;

	counts["vector"] = 3;
	counts["string"] = 7;
	counts["map"] = 11;
	counts.emplace("sort", 13);
	CHECK(counts.size() == 4);
	CHECK(counts["string"] == 7);
	CHECK(counts.find("map") != counts.end());
	CHECK(counts.find("missing") == counts.end());
	counts.erase("vector");
	CHECK(counts.size() == 3);

	int sum = 0;
	for (const auto &entry : counts)
		sum += entry.second;
	CHECK(sum == 31);
	std::printf("apex-cxx17: unordered_map ok\n");
}

static void sort_smoke()
{
	std::vector<int> numbers = { 7, 2, 9, 0, 4, 1, 8, 3, 6, 5 };

	std::sort(numbers.begin(), numbers.end());
	for (int i = 0; i < 10; i++)
		CHECK(numbers[static_cast<size_t>(i)] == i);

	std::vector<std::string> words = { "delta", "alpha", "charlie", "bravo" };
	std::sort(words.begin(), words.end());
	CHECK(words[0] == "alpha" && words[3] == "delta");
	std::printf("apex-cxx17: sort ok\n");
}

static void unique_ptr_smoke()
{
	std::unique_ptr<int> scalar(new int(41));

	*scalar += 1;
	CHECK(*scalar == 42);
	CHECK(static_cast<bool>(scalar));

	std::unique_ptr<int[]> array(new int[16]);
	for (int i = 0; i < 16; i++)
		array[i] = i * 3;
	CHECK(array[5] == 15);

	std::unique_ptr<int> moved(std::move(scalar));
	CHECK(!scalar && *moved == 42);

	auto record = std::make_unique<AlignedRecord>();
	CHECK((reinterpret_cast<std::uintptr_t>(record.get()) % 64) == 0);
	record->value = 99;
	CHECK(record->value == 99);
	std::printf("apex-cxx17: unique_ptr ok\n");
}

static void aligned_smoke()
{
	void *p = nullptr;

	CHECK(posix_memalign(&p, 64, 256) == 0);
	CHECK(p != nullptr);
	if (p) {
		CHECK((reinterpret_cast<std::uintptr_t>(p) % 64) == 0);
		std::memset(p, 0x5a, 256);
		CHECK(static_cast<unsigned char *>(p)[0] == 0x5a);
		CHECK(static_cast<unsigned char *>(p)[255] == 0x5a);
		std::free(p);
	}

	CHECK(posix_memalign(&p, 24, 64) == EINVAL);
	p = nullptr;
	CHECK(posix_memalign(&p, sizeof(void *), 32) == 0);
	CHECK(p != nullptr);
	if (p) {
		CHECK((reinterpret_cast<std::uintptr_t>(p) % sizeof(void *)) == 0);
		std::free(p);
	}
	p = std::aligned_alloc(512, 1024);
	CHECK(p != nullptr);
	if (p) {
		CHECK((reinterpret_cast<std::uintptr_t>(p) % 512) == 0);
		std::free(p);
	}
	std::printf("apex-cxx17: posix_memalign ok\n");
}

extern "C" int main(int argc, char **argv)
{
	vector_smoke();
	string_smoke();
	unordered_map_smoke();
	sort_smoke();
	unique_ptr_smoke();
	aligned_smoke();
	std::printf("apex cxx17 smoke: argc=%d argv0=%s failures=%d\n",
		    argc, argv && argv[0] ? argv[0] : "?", failures);
	std::fflush(stdout);
	std::exit(failures ? 1 : 0);
	return failures ? 1 : 0;
}
