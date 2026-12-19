/*
 * APEX C++ smoke for r9: classes, templates, and the new/delete ABI.
 * Built with -fno-exceptions -fno-rtti against the freestanding APEX
 * headers and libapex.a.
 */
#include <new>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int destroyed;

template <typename T>
class Buffer {
public:
	explicit Buffer(size_t n) : data_(new T[n]), size_(n) { }
	~Buffer() { delete[] data_; destroyed++; }
	T &operator[](size_t i) { return data_[i]; }
	const T &operator[](size_t i) const { return data_[i]; }
	size_t size() const { return size_; }
private:
	T *data_;
	size_t size_;
};

template <typename T>
static T maxof(T a, T b)
{
	return a > b ? a : b;
}

class Shape {
public:
	virtual ~Shape() { }
	virtual int area() const = 0;
};

class Rect : public Shape {
public:
	Rect(int w, int h) : w_(w), h_(h) { }
	int area() const override { return w_ * h_; }
private:
	int w_;
	int h_;
};

class Square : public Rect {
public:
	explicit Square(int s) : Rect(s, s) { }
};

static int failures;
static volatile int static_ctor_ran;

struct StaticCtor {
	StaticCtor() { static_ctor_ran = 42; }
};

static StaticCtor static_ctor;

#define CHECK(cond) \
	do { \
		if (!(cond)) { \
			fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); \
			failures++; \
		} \
	} while (0)

extern "C" int main(int argc, char **argv)
{
	Shape *shape;
	char buf[96];
	char src[] = "apex-cpp";
	char copy[16];

	CHECK(static_ctor_ran == 42);
	{
		Buffer<int> numbers(8);
		Buffer<char> text(16);

		for (size_t i = 0; i < numbers.size(); i++)
			numbers[i] = static_cast<int>(i * i);
		for (size_t i = 0; i < numbers.size(); i++)
			CHECK(numbers[i] == static_cast<int>(i * i));
		CHECK(numbers.size() == 8);
		CHECK(maxof(3, 9) == 9);
		printf("apex-cpp: new-template ok\n");

		for (size_t i = 0; i < text.size(); i++)
			text[i] = static_cast<char>('a' + i);
		CHECK(text[0] == 'a' && text[15] == 'p');
	}
	CHECK(destroyed == 2);

	shape = new Rect(3, 4);
	CHECK(shape->area() == 12);
	printf("apex-cpp: virtual ok\n");
	delete shape;
	shape = new Square(5);
	CHECK(shape->area() == 25);
	delete shape;
	printf("apex-cpp: new-delete ok\n");

	size_t n = strlen(src);
	memcpy(copy, src, n + 1);
	CHECK(n == 8 && memcmp(copy, src, n + 1) == 0);
	printf("apex-cpp: string ok\n");

	printf("apex-cpp: raii ok\n");

	snprintf(buf, sizeof buf, "%s:%d", "apex-cpp", maxof(4, 7));
	printf("apex cpp smoke: %s argc=%d argv0=%s failures=%d\n",
	       buf, argc, argv && argv[0] ? argv[0] : "?", failures);
	fflush(stdout);
	exit(failures ? 1 : 0);
}
