import random, sys

random.seed(int(sys.argv[1]) if len(sys.argv) > 1 else 1)
N = int(sys.argv[2]) if len(sys.argv) > 2 else 500
ops = [11, 11, 11, 10, 9, 6, 0, 3, 7, 1, 4, 8, 2, 5]


def end():
    r = random.random()
    if r < 0.3:
        return 0
    if r < 0.6:
        return 1
    if r < 0.8:
        return 2
    return 2 | (random.randint(0, 20) << 5) | (random.randint(0, 20) << 14) | (random.randint(0, 8) << 23)


def c():
    return random.randint(-20, 84)


out = []
for _ in range(N):
    d = random.randint(0, 2)
    s = random.randint(0, 3)
    op = random.choice(ops)
    k = random.choice("LLpPPEEA")
    if k == "L":
        out.append(f"L {d} {s} {op} {c()} {c()} {c()} {c()} {end()} {end()} {random.randint(-1, 9)} {c()} {c()}")
    elif k == "p":
        n = random.randint(0, 12)
        pts = " ".join(f"{c()} {c()}" for _ in range(n))
        out.append(f"p {d} {s} {op} {end()} {end()} {random.randint(0, 6)} {c()} {c()} {n} {pts}".rstrip())
    elif k == "P":
        n = random.randint(0, 45)
        pts = " ".join(f"{c()} {c()}" for _ in range(n))
        w = random.choice([-1, 1, 0, 3, 2])
        out.append(f"P {d} {s} {op} {w} {c()} {c()} {n} {pts}".rstrip())
    elif k == "E":
        a, b = random.randint(0, 34), random.randint(0, 34)
        t = random.choice([-1, 0, 1, 2, random.randint(0, 20)])
        out.append(f"E {d} {s} {op} {random.randint(0, 64)} {random.randint(0, 64)} {a} {b} {t} {c()} {c()}")
    else:
        a, b = random.randint(0, 34), random.randint(0, 34)
        t = random.choice([-1, 0, 1, 3, random.randint(0, 15)])
        out.append(
            f"A {d} {s} {op} {random.randint(0, 64)} {random.randint(0, 64)} {a} {b} {t} {c()} {c()} "
            f"{random.randint(-720, 720)} {random.randint(-400, 400)}"
        )
print("\n".join(out))
