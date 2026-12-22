#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

typedef struct Tree { struct Tree *left, *right; } Tree;

static Tree* build(int32_t depth) {
    Tree* t = malloc(sizeof *t);
    *t = depth == 0 ? (Tree){0} : (Tree){build(depth - 1), build(depth - 1)};
    return t;
}

static int32_t count(const Tree* t) {
    return 1 + (t->left ? count(t->left) : 0) + (t->right ? count(t->right) : 0);
}

static void destroy(Tree* t) {
    if (!t) return;
    destroy(t->left);
    destroy(t->right);
    free(t);
}

int main(void) {
    int32_t total = 0;
    for (int i = 0; i < 60; i++) {
        Tree* t = build(16);
        total += count(t);
        destroy(t);
    }
    printf("%d\n", total);
}
