// Writes a JSON text, parses it into a tree, and writes the tree again.
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct { char* at; size_t len, room; } Buffer;

static void add(Buffer* b, const char* s, size_t n) {
    if (b->len + n > b->room) {
        b->room = b->room * 2 > b->len + n ? b->room * 2 : b->len + n;
        b->at = realloc(b->at, b->room);
    }
    memcpy(b->at + b->len, s, n);
    b->len += n;
}

static void add_char(Buffer* b, char c) { add(b, &c, 1); }

static void add_format(Buffer* b, const char* format, ...) {
    char s[256];
    va_list list;
    va_start(list, format);
    int n = vsnprintf(s, sizeof s, format, list);
    va_end(list);
    add(b, s, (size_t)n);
}

typedef enum { EMPTY, TRUTH, NUMBER, TEXT, LIST, OBJECT } Kind;
typedef struct Value {
    Kind kind;
    union {
        bool truth;
        double number;
        Buffer text;
        struct { struct Value* at; size_t len, room; } list;
        struct { struct Member* at; size_t len, room; } object;
    };
} Value;
typedef struct Member { Buffer name; Value value; } Member;
typedef struct { const char* text; size_t len, at; } Parser;

static char peek(const Parser* p) { return p->at < p->len ? p->text[p->at] : 0; }

static void spaces(Parser* p) {
    while (peek(p) == ' ' || peek(p) == '\n' || peek(p) == '\t' || peek(p) == '\r') p->at++;
}

static bool expect(Parser* p, char c) {
    spaces(p);
    if (peek(p) != c) return false;
    p->at++;
    return true;
}

static bool word(Parser* p, const char* w) {
    size_t n = strlen(w);
    if (p->len - p->at < n || memcmp(p->text + p->at, w, n)) return false;
    p->at += n;
    return true;
}

static bool string(Parser* p, Buffer* to) {
    if (peek(p) != '"') return false;
    p->at++;
    size_t start = p->at;
    while (true) {
        char c = peek(p);
        if (p->at >= p->len) return false;
        if (c == '"') break;
        if (c == '\\') {
            add(to, p->text + start, p->at - start);
            p->at++;
            switch (peek(p)) {
                case 'n': add_char(to, '\n'); break;
                case 't': add_char(to, '\t'); break;
                case '"': add_char(to, '"'); break;
                case '\\': add_char(to, '\\'); break;
                default: return false;
            }
            p->at++;
            start = p->at;
        } else p->at++;
    }
    add(to, p->text + start, p->at - start);
    p->at++;
    return true;
}

static bool value(Parser* p, Value* v) {
    *v = (Value){0};
    spaces(p);
    switch (peek(p)) {
        case '{':
            p->at++;
            v->kind = OBJECT;
            spaces(p);
            if (peek(p) == '}') { p->at++; return true; }
            while (true) {
                Member m = {0};
                spaces(p);
                if (!string(p, &m.name) || !expect(p, ':') || !value(p, &m.value)) return false;
                if (v->object.len == v->object.room)
                    v->object.at = realloc(v->object.at, (v->object.room = v->object.room ? v->object.room * 2 : 4) * sizeof m);
                v->object.at[v->object.len++] = m;
                spaces(p);
                if (peek(p) != ',') break;
                p->at++;
            }
            return expect(p, '}');
        case '[':
            p->at++;
            v->kind = LIST;
            spaces(p);
            if (peek(p) == ']') { p->at++; return true; }
            while (true) {
                Value x;
                if (!value(p, &x)) return false;
                if (v->list.len == v->list.room)
                    v->list.at = realloc(v->list.at, (v->list.room = v->list.room ? v->list.room * 2 : 4) * sizeof x);
                v->list.at[v->list.len++] = x;
                spaces(p);
                if (peek(p) != ',') break;
                p->at++;
            }
            return expect(p, ']');
        case '"': v->kind = TEXT; return string(p, &v->text);
        case 't': v->kind = TRUTH; v->truth = true; return word(p, "true");
        case 'f': v->kind = TRUTH; return word(p, "false");
        case 'n': return word(p, "null");
    }
    size_t start = p->at;
    for (char c = peek(p); (c >= '0' && c <= '9') || c == '-' || c == '+' || c == '.' || c == 'e' || c == 'E'; c = peek(p)) p->at++;
    char* end;
    v->kind = NUMBER;
    v->number = strtod(p->text + start, &end);
    return end == p->text + p->at && end != p->text + start;
}

static void write_text(Buffer* to, const Buffer* s) {
    add_char(to, '"');
    for (size_t i = 0; i < s->len; i++) {
        switch (s->at[i]) {
            case '\n': add(to, "\\n", 2); break;
            case '\t': add(to, "\\t", 2); break;
            case '"': add(to, "\\\"", 2); break;
            case '\\': add(to, "\\\\", 2); break;
            default: add_char(to, s->at[i]);
        }
    }
    add_char(to, '"');
}

static void write(Buffer* to, const Value* v) {
    switch (v->kind) {
        case EMPTY: add(to, "null", 4); break;
        case TRUTH: v->truth ? add(to, "true", 4) : add(to, "false", 5); break;
        case NUMBER: add_format(to, "%.3f", v->number); break;
        case TEXT: write_text(to, &v->text); break;
        case LIST:
            add_char(to, '[');
            for (size_t i = 0; i < v->list.len; i++) {
                if (i) add_char(to, ',');
                write(to, &v->list.at[i]);
            }
            add_char(to, ']');
            break;
        case OBJECT:
            add_char(to, '{');
            for (size_t i = 0; i < v->object.len; i++) {
                if (i) add_char(to, ',');
                write_text(to, &v->object.at[i].name);
                add_char(to, ':');
                write(to, &v->object.at[i].value);
            }
            add_char(to, '}');
    }
}

static double sum(const Value* v) {
    double total = 0;
    if (v->kind == NUMBER) return v->number;
    if (v->kind == LIST) for (size_t i = 0; i < v->list.len; i++) total += sum(&v->list.at[i]);
    if (v->kind == OBJECT) for (size_t i = 0; i < v->object.len; i++) total += sum(&v->object.at[i].value);
    return total;
}

static void destroy(Value* v) {
    if (v->kind == TEXT) free(v->text.at);
    if (v->kind == LIST) {
        for (size_t i = 0; i < v->list.len; i++) destroy(&v->list.at[i]);
        free(v->list.at);
    }
    if (v->kind == OBJECT) {
        for (size_t i = 0; i < v->object.len; i++) {
            free(v->object.at[i].name.at);
            destroy(&v->object.at[i].value);
        }
        free(v->object.at);
    }
}

int main(void) {
    Buffer text = {0};
    int64_t x = 42;
    add_char(&text, '[');
    for (int i = 0; i < 20000; i++) {
        x = (x * 1103515245 + 12345) % 2147483648;
        if (i) add(&text, ",\n", 2);
        add_format(&text, "{\"id\": %d, \"name\": \"user %ld\", \"score\": %ld.%ld, \"tags\": [\"a\\tb\", \"say \\\"hi\\\"\", \"äöü\"], ", i, x % 1000, x % 100000, x / 7 % 10);
        add_format(&text, "\"active\": %s, \"parent\": null, \"place\": {\"x\": %ld, \"y\": -%ld.5}}", x % 2 == 0 ? "true" : "false", x % 360, x % 90);
    }
    add_char(&text, ']');
    size_t len = text.len;
    add_char(&text, 0); // `strtod` needs an end
    double total = 0;
    size_t length = 0;
    for (int i = 0; i < 12; i++) {
        Parser p = {text.at, len, 0};
        Value v;
        if (!value(&p, &v)) return printf("not JSON at %zu\n", p.at), 0;
        total += sum(&v);
        Buffer again = {0};
        write(&again, &v);
        length += again.len;
        free(again.at);
        destroy(&v);
    }
    printf("%zu %.1f %zu\n", len, total, length);
    free(text.at);
}
