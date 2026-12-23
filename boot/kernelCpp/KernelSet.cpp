#include "KernelSet.h"

namespace {

char* trim(char* value) {
    while (*value == ' ' || *value == '\t') {
        ++value;
    }
    char* end = value;
    while (*end) {
        ++end;
    }
    while (end > value && (end[-1] == ' ' || end[-1] == '\t' || end[-1] == '\r')) {
        --end;
    }
    *end = 0;
    return value;
}

bool text_equal(const char* left, const char* right) {
    uint32_t i = 0;
    while (left[i] && right[i] && left[i] == right[i]) ++i;
    return left[i] == right[i];
}

void unquote(char*& value) {
    uint32_t length = 0;
    while (value[length]) {
        ++length;
    }
    if (length >= 2 && ((value[0] == '\'' && value[length - 1] == '\'') ||
                        (value[0] == '"' && value[length - 1] == '"'))) {
        value[length - 1] = 0;
        ++value;
    }
}

bool valid_lines(const uint8_t* data, uint32_t size) {
    uint32_t start = 0;
    while (start < size) {
        uint32_t end = start;
        while (end < size && data[end] != '\n') ++end;
        uint32_t first = start;
        uint32_t last = end;
        while (first < last && (data[first] == ' ' || data[first] == '\t' || data[first] == '\r')) ++first;
        while (last > first && (data[last - 1] == ' ' || data[last - 1] == '\t' || data[last - 1] == '\r')) --last;
        if (first == last || data[first] == '#') return false;
        if (end == size) return true;
        start = end + 1;
        if (start == size) return true;
    }
    return false;
}

bool append_text(char* output, uint32_t capacity, uint32_t& at, const char* text) {
    for (uint32_t i = 0; text[i]; ++i) {
        if (at + 1 >= capacity) return false;
        output[at++] = text[i];
    }
    output[at] = 0;
    return true;
}

int hex_value(char value) {
    if (value >= '0' && value <= '9') return value - '0';
    if (value >= 'a' && value <= 'f') return value - 'a' + 10;
    if (value >= 'A' && value <= 'F') return value - 'A' + 10;
    return -1;
}

} // namespace

bool kernel_set_paths(const char* folder, char* list_path, uint32_t list_capacity,
                      char* kernel_path, uint32_t kernel_capacity) {
    if (!folder || !list_path || !kernel_path || list_capacity == 0 ||
        kernel_capacity == 0) return false;
    const char* prefix = "/MantOS/kernel/";
    uint32_t list_at = 0;
    uint32_t kernel_at = 0;
    if (!append_text(list_path, list_capacity, list_at, prefix) ||
        !append_text(kernel_path, kernel_capacity, kernel_at, prefix) ||
        !append_text(list_path, list_capacity, list_at, folder) ||
        !append_text(kernel_path, kernel_capacity, kernel_at, folder) ||
        !append_text(list_path, list_capacity, list_at, "/set.yml") ||
        !append_text(kernel_path, kernel_capacity, kernel_at, "/kernel.sys")) {
        return false;
    }
    return true;
}

bool parse_kernel_set(const uint8_t* data, uint32_t size, KernelSetInfo& info) {
    if (!data || size == 0 || size > 512 || !valid_lines(data, size)) return false;
    char text[513];
    for (uint32_t i = 0; i < size; ++i) {
        if (data[i] == 0) return false;
        text[i] = (char)data[i];
    }
    text[size] = 0;
    info = KernelSetInfo{};
    bool have_version = false, have_kernel = false, have_size = false, have_hash = false;
    char* line = text;
    while (line && *line) {
        char* next = line;
        while (*next && *next != '\n') ++next;
        if (*next) *next++ = 0;
        char* colon = line;
        while (*colon && *colon != ':') ++colon;
        if (*colon != ':') return false;
        *colon++ = 0;
        char* name = trim(line);
        char* value = trim(colon);
        unquote(value);
        if (text_equal(name, "version") && !have_version) {
            uint32_t length = 0;
            while (value[length]) {
                unsigned char c = (unsigned char)value[length];
                if (c < 0x20 || c > 0x7e || length == 40) return false;
                info.version[length] = value[length];
                ++length;
            }
            if (length == 0) return false;
            info.version[length] = 0;
            have_version = true;
        } else if (text_equal(name, "kernel") && !have_kernel) {
            if (!text_equal(value, "kernel.sys")) return false;
            have_kernel = true;
        } else if (text_equal(name, "size") && !have_size) {
            if (!value[0] || value[0] < '0' || value[0] > '9') return false;
            uint64_t number = 0;
            for (uint32_t i = 0; value[i]; ++i) {
                if (value[i] < '0' || value[i] > '9') return false;
                uint32_t digit = (uint32_t)(value[i] - '0');
                if (number > 429496729ULL ||
                    (number == 429496729ULL && digit > 5)) return false;
                number = number * 10 + digit;
            }
            if (number == 0) return false;
            info.size = (uint32_t)number;
            have_size = true;
        } else if (text_equal(name, "sha256") && !have_hash) {
            uint32_t length = 0;
            while (value[length]) ++length;
            if (length != 64) return false;
            for (uint32_t i = 0; i < 32; ++i) {
                int high = hex_value(value[i * 2]);
                int low = hex_value(value[i * 2 + 1]);
                if (high < 0 || low < 0) return false;
                info.sha256[i] = (uint8_t)((high << 4) | low);
            }
            if (value[64] != 0) return false;
            have_hash = true;
        } else {
            return false;
        }
        line = next;
    }
    return have_version && have_kernel && have_size && have_hash;
}

bool kernel_set_matches(const KernelSetInfo& info, uint32_t size,
                        const uint8_t digest[32]) {
    if (size != info.size) return false;
    uint8_t difference = 0;
    for (uint32_t i = 0; i < 32; ++i) difference |= info.sha256[i] ^ digest[i];
    return difference == 0;
}
