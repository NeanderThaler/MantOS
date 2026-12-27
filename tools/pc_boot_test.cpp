#include <cassert>
#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

#include "Fat32.h"
#include "KernelSet.h"
#include "KernelState.h"
#include "Sha256.h"
#include "BootMemory.h"

namespace {

const uint32_t SECTOR = 512;

void put16(uint8_t* p, uint16_t v) { p[0] = v; p[1] = v >> 8; }
void put32(uint8_t* p, uint32_t v) {
    p[0] = v; p[1] = v >> 8; p[2] = v >> 16; p[3] = v >> 24;
}

struct Image {
    std::vector<uint8_t> bytes;
    uint32_t spc;
    uint32_t fat_start;
    uint32_t data_start;
    uint32_t clusters;
    uint32_t fat_count;

    Image(uint32_t sectors_per_cluster = 1, uint32_t fats = 1, uint32_t active_fat = 0)
        : bytes((sectors_per_cluster > 14 ? 20 * sectors_per_cluster + 6 : 300) * SECTOR +
                (fats - 1) * 4 * SECTOR, 0),
          spc(sectors_per_cluster), fat_start(2), data_start(2 + 4 * fats),
          clusters((bytes.size() / SECTOR - data_start) / spc), fat_count(fats) {
        const uint32_t total_sectors = bytes.size() / SECTOR;
        bytes[510] = 0x55; bytes[511] = 0xaa;
        bytes[446 + 4] = 0x0c;
        put32(bytes.data() + 446 + 8, 1);
        put32(bytes.data() + 446 + 12, total_sectors - 1);
        uint8_t* bpb = bytes.data() + SECTOR;
        bpb[510] = 0x55; bpb[511] = 0xaa;
        put16(bpb + 11, SECTOR);
        bpb[13] = spc;
        put16(bpb + 14, 1);
        bpb[16] = fat_count;
        put16(bpb + 17, 0);
        put32(bpb + 32, total_sectors - 1);
        put32(bpb + 36, 4);
        put32(bpb + 44, 2);
        put16(bpb + 40, fat_count > 1 ? 0x80 | active_fat : 0);
        for (uint32_t fat = 0; fat < fat_count; ++fat) {
            for (uint32_t cluster = 2; cluster < clusters + 2; ++cluster) {
                set_fat(fat, cluster, 0x0fffffff);
            }
        }
    }

    uint8_t* sector(uint32_t lba) { return bytes.data() + lba * SECTOR; }
    void set_fat(uint32_t fat, uint32_t cluster, uint32_t value) {
        put32(sector(fat_start + fat * 4) + cluster * 4, value);
    }
    void set_fat(uint32_t cluster, uint32_t value) { set_fat(0, cluster, value); }
    void chain(uint32_t fat, const std::vector<uint32_t>& clusters) {
        for (uint32_t i = 0; i + 1 < clusters.size(); ++i) {
            set_fat(fat, clusters[i], clusters[i + 1]);
        }
        if (!clusters.empty()) set_fat(fat, clusters.back(), 0x0fffffff);
    }
    void chain(const std::vector<uint32_t>& clusters) { chain(0, clusters); }
    void directory(uint32_t cluster, const std::vector<uint8_t>& entries) {
        assert(entries.size() <= (uint32_t)spc * SECTOR);
        std::memcpy(sector(data_start + (cluster - 2) * spc), entries.data(), entries.size());
    }
};

uint8_t checksum(const uint8_t* entry) {
    uint8_t sum = 0;
    for (uint32_t i = 0; i < 11; ++i) {
        sum = (uint8_t)(((sum & 1) << 7) | (sum >> 1));
        sum += entry[i];
    }
    return sum;
}

void long_entry(std::vector<uint8_t>& out, const std::string& name,
                const uint8_t* short_name) {
    std::vector<uint16_t> chars;
    for (char c : name) chars.push_back((uint8_t)c);
    chars.push_back(0);
    while (chars.size() % 13) chars.push_back(0xffff);
    uint32_t parts = chars.size() / 13;
    for (uint32_t part = parts; part >= 1; --part) {
        uint8_t entry[32] = {};
        entry[0] = part | (part == parts ? 0x40 : 0);
        entry[11] = 0x0f;
        entry[13] = checksum(short_name);
        const uint32_t positions[13] = {1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30};
        for (uint32_t i = 0; i < 13; ++i) {
            uint16_t value = chars[(part - 1) * 13 + i];
            entry[positions[i]] = value;
            entry[positions[i] + 1] = value >> 8;
        }
        out.insert(out.end(), entry, entry + 32);
    }
}

void named_entry(std::vector<uint8_t>& out, const std::string& name, uint8_t attr,
                 uint32_t cluster, uint32_t size, bool long_name = false) {
    if (!long_name) {
        std::string short_name = name;
        size_t dot = short_name.find('.');
        std::string base = dot == std::string::npos ? short_name : short_name.substr(0, dot);
        std::string extension = dot == std::string::npos ? "" : short_name.substr(dot + 1);
        base.resize(8, ' ');
        extension.resize(3, ' ');
        short_name = base + extension;
        uint8_t raw[32] = {};
        std::memcpy(raw, short_name.data(), 11);
        raw[11] = attr;
        put16(raw + 20, cluster >> 16);
        put16(raw + 26, cluster & 0xffff);
        put32(raw + 28, size);
        if (long_name) long_entry(out, name, raw);
        out.insert(out.end(), raw, raw + 32);
    } else {
        std::string short_name = name;
        size_t dot = short_name.find('.');
        std::string base = dot == std::string::npos ? short_name : short_name.substr(0, dot);
        std::string extension = dot == std::string::npos ? "" : short_name.substr(dot + 1);
        base.resize(8, ' ');
        extension.resize(3, ' ');
        short_name = base + extension;
        uint8_t raw[32] = {};
        std::memcpy(raw, short_name.data(), 11);
        raw[11] = attr;
        put16(raw + 20, cluster >> 16);
        put16(raw + 26, cluster & 0xffff);
        put32(raw + 28, size);
        long_entry(out, name, raw);
        out.insert(out.end(), raw, raw + 32);
    }
}

bool read_sector(void* context, uint64_t lba, uint8_t* output, uint32_t count) {
    Image* image = static_cast<Image*>(context);
    if (count == 0 || lba >= image->bytes.size() / SECTOR ||
        count > image->bytes.size() / SECTOR - lba) return false;
    for (uint32_t index = 0; index < count; ++index) {
        std::memcpy(output + index * SECTOR, image->sector(lba + index), SECTOR);
    }
    return true;
}

std::vector<uint8_t> make_set(const std::vector<uint8_t>& kernel) {
    Sha256 sha;
    uint8_t digest[32];
    sha.update(kernel.data(), kernel.size());
    sha.finish(digest);
    const char* hex = "0123456789abcdef";
    std::string text = "version: test\nkernel: kernel.sys\nsize: " +
                       std::to_string(kernel.size()) + "\nsha256: ";
    for (uint8_t value : digest) {
        text += hex[value >> 4];
        text += hex[value & 15];
    }
    text += "\n";
    return std::vector<uint8_t>(text.begin(), text.end());
}

Image make_image(uint32_t spc, bool long_names = true, uint32_t fats = 1,
                 uint32_t active_fat = 0) {
    Image image(spc, fats, active_fat);
    std::vector<uint8_t> root, mantos, kernel, current, fallback;
    named_entry(root, "MantOS", 0x10, 3, 0, long_names);
    named_entry(mantos, "kernel", 0x10, 4, 0, long_names);
    named_entry(kernel, "current", 0x10, 5, 0, long_names);
    named_entry(kernel, "fallback", 0x10, 6, 0, long_names);
    std::vector<uint8_t> kernel_data(1400);
    for (uint32_t i = 0; i < kernel_data.size(); ++i) kernel_data[i] = i * 37;
    std::vector<uint8_t> list = make_set(kernel_data);
    named_entry(current, "set.yml", 0x20, 7, list.size(), long_names);
    named_entry(current, "kernel.sys", 0x20, 10, kernel_data.size(), long_names);
    named_entry(fallback, "set.yml", 0x20, 8, list.size(), long_names);
    named_entry(fallback, "kernel.sys", 0x20, 11, kernel_data.size(), long_names);
    image.directory(2, root);
    image.directory(3, mantos);
    image.directory(4, kernel);
    image.directory(5, current);
    image.directory(6, fallback);
    std::memcpy(image.sector(image.data_start + (7 - 2) * spc), list.data(), list.size());
    std::memcpy(image.sector(image.data_start + (8 - 2) * spc), list.data(), list.size());
    if (spc == 1) {
        image.chain({10, 12, 14});
        for (uint32_t i = 0; i < 3; ++i) {
            uint32_t cluster = i == 0 ? 10 : i == 1 ? 12 : 14;
            uint32_t offset = i * SECTOR;
            uint32_t amount = kernel_data.size() - offset < SECTOR ? kernel_data.size() - offset : SECTOR;
            std::memcpy(image.sector(image.data_start + (cluster - 2)), kernel_data.data() + offset, amount);
        }
        image.chain({11, 13, 15});
        for (uint32_t i = 0; i < 3; ++i) {
            uint32_t cluster = i == 0 ? 11 : i == 1 ? 13 : 15;
            std::memcpy(image.sector(image.data_start + (cluster - 2)), kernel_data.data() + i * SECTOR,
                        i == 2 ? 164 : SECTOR);
        }
    } else {
        const uint32_t sectors_per_cluster = spc;
        const uint32_t clusters[] = {10, 12};
        for (uint32_t part = 0; part < 2; ++part) {
            const uint32_t cluster = clusters[part];
            image.chain(part == 0 ? std::vector<uint32_t>{10, 12}
                                  : std::vector<uint32_t>{11, 13});
            for (uint32_t sector = 0; sector < sectors_per_cluster; ++sector) {
                const uint32_t offset = (part * 2 + sector) * SECTOR;
                const uint32_t amount = offset < kernel_data.size()
                    ? (kernel_data.size() - offset < SECTOR ? kernel_data.size() - offset : SECTOR)
                    : 0;
                if (amount != 0) {
                    std::memcpy(image.sector(image.data_start + (cluster - 2) * spc + sector),
                                kernel_data.data() + offset, amount);
                }
            }
        }
    }
    return image;
}

void test_sha() {
    const char* vectors[] = {"", "abc"};
    const char* expected[] = {
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"};
    for (uint32_t i = 0; i < 2; ++i) {
        Sha256 sha;
        uint8_t digest[32];
        sha.update(reinterpret_cast<const uint8_t*>(vectors[i]), std::strlen(vectors[i]));
        sha.finish(digest);
        char text[65];
        const char* hex = "0123456789abcdef";
        for (uint32_t j = 0; j < 32; ++j) {
            text[j * 2] = hex[digest[j] >> 4]; text[j * 2 + 1] = hex[digest[j] & 15];
        }
        text[64] = 0;
        assert(std::strcmp(text, expected[i]) == 0);
    }
}

void test_reader(uint32_t spc, bool long_names = true) {
    Image image = make_image(spc, long_names);
    Fat32Reader fat;
    assert(fat.mount(&image, read_sector, image.bytes.size() / SECTOR));
    Fat32File file;
    assert(fat.find("/mantos/kernel/current/kernel.sys", file));
    assert(file.size == 1400);
    std::vector<uint8_t> output(file.size);
    uint32_t size = 0;
    uint8_t digest[32];
    assert(fat.read(file, output.data(), output.size(), &size, digest));
    assert(size == 1400);
    for (uint32_t i = 0; i < size; ++i) assert(output[i] == (uint8_t)(i * 37));
    KernelSetInfo info;
    std::vector<uint8_t> list = make_set(output);
    assert(parse_kernel_set(list.data(), list.size(), info));
    assert(kernel_set_matches(info, size, digest));
    info.sha256[0] ^= 1;
    assert(!kernel_set_matches(info, size, digest));
}

void test_zero_range() {
    for (uint32_t length = 0; length <= 9; ++length) {
        std::vector<uint8_t> memory(32, 0xa5);
        memory_zero_range(memory.data(), 8, 8 + length);
        for (uint32_t i = 0; i < 8; ++i) assert(memory[i] == 0xa5);
        for (uint32_t i = 8; i < 8 + length; ++i) assert(memory[i] == 0);
        for (uint32_t i = 8 + length; i < memory.size(); ++i) assert(memory[i] == 0xa5);
    }
}

void test_active_fat() {
    Image image = make_image(1, true, 2, 1);
    image.set_fat(0, 10, 0x0fffffff);
    image.chain(1, {10, 12, 14});
    Fat32Reader fat;
    assert(fat.mount(&image, read_sector, image.bytes.size() / SECTOR));
    std::vector<uint8_t> output(1400);
    uint32_t size = 0;
    assert(fat.read_path("/mantos/kernel/current/kernel.sys", output.data(), output.size(), &size));
    assert(size == output.size());
    for (uint32_t i = 0; i < size; ++i) assert(output[i] == (uint8_t)(i * 37));
}

void test_long_name_limit() {
    Image image = make_image(1);
    std::vector<uint8_t> root;
    std::string long_name(255, 'x');
    named_entry(root, long_name, 0x20, 20, 1, true);
    named_entry(root, "wanted", 0x20, 21, 1);
    image.chain({2, 3});
    image.directory(2, std::vector<uint8_t>(root.begin(), root.begin() + SECTOR));
    image.directory(3, std::vector<uint8_t>(root.begin() + SECTOR, root.end()));
    Fat32Reader fat;
    assert(fat.mount(&image, read_sector, image.bytes.size() / SECTOR));
    Fat32File file;
    assert(fat.find("/wanted", file));
    assert(file.first_cluster == 21);
}

void test_used_sectors() {
    Image image = make_image(8);
    for (uint32_t cluster = 13; cluster < image.clusters + 2; ++cluster) {
        image.set_fat(cluster, 0);
    }
    Fat32Reader fat;
    assert(fat.mount(&image, read_sector, image.bytes.size() / SECTOR));
    uint64_t used = 0;
    assert(fat.used_sectors(used));
    assert(used == 5 + 11 * 8);

    for (uint32_t cluster = 2; cluster < image.clusters + 2; ++cluster) {
        image.set_fat(cluster, 0);
    }
    assert(fat.mount(&image, read_sector, image.bytes.size() / SECTOR));
    assert(!fat.used_sectors(used));
}

void test_partition_overrun() {
    Image image = make_image(1);
    put32(image.bytes.data() + 446 + 12, 2);
    Fat32Reader fat;
    assert(!fat.mount(&image, read_sector, image.bytes.size() / SECTOR));

    image = make_image(1);
    put32(image.bytes.data() + SECTOR + 44, 0x0ffffff0U);
    assert(!fat.mount(&image, read_sector, image.bytes.size() / SECTOR));
}

void put64(uint8_t* p, uint64_t value) {
    for (uint32_t i = 0; i < 8; ++i) p[i] = (uint8_t)(value >> (i * 8));
}

void test_memory_map() {
    std::vector<uint8_t> map(4 + 24, 0);
    map[0] = 1;
    put64(map.data() + 4, 0);
    put64(map.data() + 12, 0x1000000);
    map[20] = 1;
    put32(map.data() + 24, 1);
    assert(memory_range_usable(map.data(), 0x100000, 0x1E0000));
    map[20] = 2;
    assert(!memory_range_usable(map.data(), 0x100000, 0x1E0000));
    map[20] = 1;
    put64(map.data() + 12, 0x100000);
    assert(!memory_range_usable(map.data(), 0x100000, 1));

    std::vector<uint8_t> disabled(4 + 24, 0);
    disabled[0] = 1;
    put64(disabled.data() + 4, 0);
    put64(disabled.data() + 12, 0x1000000);
    disabled[20] = 1;
    put32(disabled.data() + 24, 0);
    assert(!memory_range_usable(disabled.data(), 0x100000, 0x1000));
    put32(disabled.data() + 24, 1);
}

void test_boot_state() {
    BootState state = {42, 0, 1, 3, 2};
    uint8_t sector[512];
    boot_state_encode(state, sector);
    BootState decoded;
    assert(boot_state_decode(sector, decoded));
    assert(decoded.sequence == 42 && decoded.candidate == 3 && decoded.trial == 2);
    sector[16] ^= 1;
    assert(!boot_state_decode(sector, decoded));
    BootState resolved;
    assert(boot_select(0, false, resolved) == BOOT_ACTIVE);
    assert(resolved.active == 0 && resolved.fallback == 1);
}

void test_kernel_paths() {
    Image image = make_image(1);
    Fat32Reader fat;
    assert(fat.mount(&image, read_sector, image.bytes.size() / SECTOR));
    char list_path[64];
    char kernel_path[64];
    assert(kernel_set_paths("current", list_path, sizeof list_path,
                            kernel_path, sizeof kernel_path));
    assert(std::strcmp(list_path, "/MantOS/kernel/current/set.yml") == 0);
    assert(std::strcmp(kernel_path, "/MantOS/kernel/current/kernel.sys") == 0);
    assert(!kernel_set_paths("current", list_path, 4, kernel_path, sizeof kernel_path));
    Fat32File file;
    assert(fat.find(kernel_path, file));
}

void test_set_validation() {
    std::vector<uint8_t> kernel(32, 7);
    std::vector<uint8_t> list = make_set(kernel);
    KernelSetInfo info;
    assert(parse_kernel_set(list.data(), list.size(), info));
    std::string text(list.begin(), list.end());
    const std::string invalid[] = {
        "version: x\nkernel: other.sys\nsize: 32\nsha256: 00",
        "version: x\nkernel: kernel.sys\nsize: 4294967296\nsha256: 00",
        "version: x\nkernel: kernel.sys\nsize: 32\nsha256: 00",
        "s: x\nversion: x\nkernel: kernel.sys\nsize: 32\nsha256: 00",
        "version: " + std::string(41, 'x') +
            "\nkernel: kernel.sys\nsize: 32\nsha256: 00",
        "\nversion: x\nkernel: kernel.sys\nsize: 32\nsha256: 00",
        "   \nversion: x\nkernel: kernel.sys\nsize: 32\nsha256: 00",
        "# comment\nversion: x\nkernel: kernel.sys\nsize: 32\nsha256: 00",
        "version: x\n\nkernel: kernel.sys\nsize: 32\nsha256: 00"};
    for (const std::string& candidate : invalid) {
        std::vector<uint8_t> bytes(candidate.begin(), candidate.end());
        assert(!parse_kernel_set(bytes.data(), bytes.size(), info));
    }
    std::vector<uint8_t> truncated(list.begin(), list.end() - 3);
    assert(!parse_kernel_set(truncated.data(), truncated.size(), info));
}

void test_damage() {
    Image image = make_image(1);
    Fat32Reader fat;
    assert(fat.mount(&image, read_sector, image.bytes.size() / SECTOR));
    Fat32File file;
    assert(fat.find("/MantOS/kernel/current/kernel.sys", file));
    image.set_fat(12, 10);
    std::vector<uint8_t> output(file.size);
    uint32_t size;
    assert(!fat.read(file, output.data(), output.size(), &size));

    image = make_image(1);
    assert(fat.mount(&image, read_sector, image.bytes.size() / SECTOR));
    assert(fat.find("/MantOS/kernel/current/kernel.sys", file));
    image.set_fat(10, 0x0fffffff);
    assert(!fat.read(file, output.data(), output.size(), &size));

    image = make_image(1);
    assert(fat.mount(&image, read_sector, image.bytes.size() / SECTOR));
    assert(fat.find("/MantOS/kernel/current/kernel.sys", file));
    file.size = 1401;
    assert(!fat.read(file, output.data(), output.size(), &size));
}

} // namespace

int main() {
    test_sha();
    test_reader(1);
    test_reader(8);
    test_reader(64);
    test_reader(1, false);
    test_reader(8, false);
    test_zero_range();
    test_active_fat();
    test_set_validation();
    test_damage();
    test_used_sectors();
    test_long_name_limit();
    test_partition_overrun();
    test_memory_map();
    test_kernel_paths();
    test_boot_state();
    std::puts("pc boot host tests passed");
    return 0;
}
