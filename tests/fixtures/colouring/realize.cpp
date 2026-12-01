extern int getFirst();
extern int getSecond();
extern int getThird();
extern void consume(int, int, int);

int realizeOrder() {
  int first = getFirst();
  int second = getSecond();
  int third = getThird();
  consume(first, second, third);
  return first + second * third;
}

struct Step {
  int kind;
  float duration;
};

extern void append(const Step&);

void realizeDuration(int count) {
  const float duration = 1.f;
  const int nearbyKind = 4;
  for (int i = 0; i < count; ++i) {
    Step step = {nearbyKind, duration};
    append(step);
  }
}
