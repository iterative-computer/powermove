// Asks the graphics card through Vulkan. One mode per run, one line of JSON.
//   card about            name, driver, memory, and what the engine asks of a device
//   card table IN OUTDIR  sin.f32, dot.f32, hash.f32 and fused.f32, a million answers each
//   card ray              traces rays at a triangle and checks every one
// Exit code 3: there is no card here. CARD_STAND_IN=1 lets a software one answer.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan.h>
#include "ray.h"
#include "table.h"

#define COUNT (1024u * 1024u)
#define RAYS (256u * 256u)

static VkPhysicalDevice phys;
static VkDevice dev;
static VkQueue queue;
static uint32_t family;
static VkCommandPool pool;

static void must(VkResult r, const char *what) {
    if (r == VK_SUCCESS) return;
    fprintf(stderr, "%s failed: VkResult %d\n", what, r);
    exit(1);
}

static void find_card(void) {
    VkApplicationInfo app = {VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_2};
    VkInstanceCreateInfo info = {VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app};
    VkInstance instance;
    VkResult made = vkCreateInstance(&info, NULL, &instance);
    VkPhysicalDevice all[16];
    uint32_t n = 16;
    if (made == VK_SUCCESS) vkEnumeratePhysicalDevices(instance, &n, all);
    else n = 0;
    int best = 0;
    for (uint32_t i = 0; i < n; i++) {
        VkPhysicalDeviceProperties p;
        vkGetPhysicalDeviceProperties(all[i], &p);
        int rank = p.deviceType == VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU ? 3
            : p.deviceType != VK_PHYSICAL_DEVICE_TYPE_CPU ? 2
            : getenv("CARD_STAND_IN") ? 1 : 0;
        if (rank > best) best = rank, phys = all[i];
    }
    if (best) return;
    fprintf(stderr, "no card: vkCreateInstance %d, %u devices, none of them a graphics card\n", made, n);
    exit(3);
}

static int has_extension(const char *name) {
    static VkExtensionProperties all[1024];
    uint32_t n = 1024;
    vkEnumerateDeviceExtensionProperties(phys, NULL, &n, all);
    for (uint32_t i = 0; i < n; i++)
        if (!strcmp(all[i].extensionName, name)) return 1;
    return 0;
}

static int formats_have(const VkFormat *formats, int n, VkFormatFeatureFlags want) {
    for (int i = 0; i < n; i++) {
        VkFormatProperties p;
        vkGetPhysicalDeviceFormatProperties(phys, formats[i], &p);
        if ((p.optimalTilingFeatures & want) != want) return 0;
    }
    return 1;
}

static int has_rays(void) {
    return has_extension(VK_KHR_RAY_QUERY_EXTENSION_NAME)
        && has_extension(VK_KHR_ACCELERATION_STRUCTURE_EXTENSION_NAME)
        && has_extension(VK_KHR_DEFERRED_HOST_OPERATIONS_EXTENSION_NAME);
}

static void about(void) {
    VkPhysicalDeviceDriverProperties driver = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES};
    VkPhysicalDeviceMaintenance3Properties m3 = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MAINTENANCE_3_PROPERTIES, &driver};
    VkPhysicalDeviceProperties2 p = {VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, &m3};
    vkGetPhysicalDeviceProperties2(phys, &p);
    VkPhysicalDeviceMemoryProperties memory;
    vkGetPhysicalDeviceMemoryProperties(phys, &memory);
    uint64_t bytes = 0;
    for (uint32_t i = 0; i < memory.memoryHeapCount; i++)
        if ((memory.memoryHeaps[i].flags & VK_MEMORY_HEAP_DEVICE_LOCAL_BIT) && memory.memoryHeaps[i].size > bytes)
            bytes = memory.memoryHeaps[i].size;
    // The same formats and uses wgpu asks for before it reports each feature.
    const VkFormat norm16[] = {VK_FORMAT_R16_UNORM, VK_FORMAT_R16_SNORM, VK_FORMAT_R16G16_UNORM,
        VK_FORMAT_R16G16_SNORM, VK_FORMAT_R16G16B16A16_UNORM, VK_FORMAT_R16G16B16A16_SNORM};
    const VkFormat float32[] = {VK_FORMAT_R32_SFLOAT, VK_FORMAT_R32G32_SFLOAT, VK_FORMAT_R32G32B32A32_SFLOAT};
    const VkPhysicalDeviceLimits *l = &p.properties.limits;
    uint32_t v = p.properties.apiVersion;
    printf("{\"name\":\"%s\",\"driver\":\"%s %s\",\"vulkan\":\"%u.%u.%u\",\"memory\":%llu,"
           "\"norm16\":%d,\"float32_filter\":%d,\"float32_blend\":%d,\"ray_query\":%d,"
           "\"texture\":%u,\"storage_buffers\":%u,\"storage_textures\":%u,\"stage_resources\":%u,"
           "\"storage_range\":%u,\"allocation\":%llu}\n",
        p.properties.deviceName, driver.driverName, driver.driverInfo,
        VK_API_VERSION_MAJOR(v), VK_API_VERSION_MINOR(v), VK_API_VERSION_PATCH(v), (unsigned long long)bytes,
        formats_have(norm16, 6, VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT | VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT
            | VK_FORMAT_FEATURE_TRANSFER_SRC_BIT | VK_FORMAT_FEATURE_TRANSFER_DST_BIT),
        formats_have(float32, 3, VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT),
        formats_have(float32, 3, VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BLEND_BIT), has_rays(),
        l->maxImageDimension2D, l->maxPerStageDescriptorStorageBuffers, l->maxPerStageDescriptorStorageImages,
        l->maxPerStageResources, l->maxStorageBufferRange, (unsigned long long)m3.maxMemoryAllocationSize);
}

static void open_card(int rays) {
    uint32_t n = 16;
    VkQueueFamilyProperties families[16];
    vkGetPhysicalDeviceQueueFamilyProperties(phys, &n, families);
    for (family = 0; family < n && !(families[family].queueFlags & VK_QUEUE_COMPUTE_BIT); family++) {}
    float one = 1;
    VkDeviceQueueCreateInfo q = {VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueFamilyIndex = family, .queueCount = 1, .pQueuePriorities = &one};
    VkPhysicalDeviceBufferDeviceAddressFeatures address = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_BUFFER_DEVICE_ADDRESS_FEATURES, .bufferDeviceAddress = 1};
    VkPhysicalDeviceAccelerationStructureFeaturesKHR structure = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ACCELERATION_STRUCTURE_FEATURES_KHR, &address, .accelerationStructure = 1};
    VkPhysicalDeviceRayQueryFeaturesKHR query = {
        VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_RAY_QUERY_FEATURES_KHR, &structure, .rayQuery = 1};
    const char *names[] = {VK_KHR_RAY_QUERY_EXTENSION_NAME, VK_KHR_ACCELERATION_STRUCTURE_EXTENSION_NAME,
        VK_KHR_DEFERRED_HOST_OPERATIONS_EXTENSION_NAME};
    VkDeviceCreateInfo info = {VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, rays ? &query : NULL,
        .queueCreateInfoCount = 1, .pQueueCreateInfos = &q,
        .enabledExtensionCount = rays ? 3 : 0, .ppEnabledExtensionNames = names};
    must(vkCreateDevice(phys, &info, NULL, &dev), "vkCreateDevice");
    vkGetDeviceQueue(dev, family, 0, &queue);
    VkCommandPoolCreateInfo pi = {VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .queueFamilyIndex = family};
    must(vkCreateCommandPool(dev, &pi, NULL, &pool), "vkCreateCommandPool");
}

typedef struct { VkBuffer buffer; VkDeviceAddress address; void *map; } Buffer;

static Buffer buffer(VkDeviceSize size, VkBufferUsageFlags usage) {
    Buffer b = {0};
    int addressed = (usage & VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT) != 0;
    VkBufferCreateInfo info = {VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = size, .usage = usage};
    must(vkCreateBuffer(dev, &info, NULL, &b.buffer), "vkCreateBuffer");
    VkMemoryRequirements need;
    vkGetBufferMemoryRequirements(dev, b.buffer, &need);
    VkPhysicalDeviceMemoryProperties memory;
    vkGetPhysicalDeviceMemoryProperties(phys, &memory);
    VkMemoryPropertyFlags want = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    uint32_t type = 0;
    while (type < memory.memoryTypeCount
        && !((need.memoryTypeBits >> type & 1) && (memory.memoryTypes[type].propertyFlags & want) == want)) type++;
    VkMemoryAllocateFlagsInfo flags = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_FLAGS_INFO,
        .flags = VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT};
    VkMemoryAllocateInfo ai = {VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, addressed ? &flags : NULL, need.size, type};
    VkDeviceMemory m;
    must(vkAllocateMemory(dev, &ai, NULL, &m), "vkAllocateMemory");
    must(vkBindBufferMemory(dev, b.buffer, m, 0), "vkBindBufferMemory");
    must(vkMapMemory(dev, m, 0, VK_WHOLE_SIZE, 0, &b.map), "vkMapMemory");
    if (addressed) {
        VkBufferDeviceAddressInfo a = {VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO, .buffer = b.buffer};
        b.address = vkGetBufferDeviceAddress(dev, &a);
    }
    return b;
}

static VkCommandBuffer begin(void) {
    VkCommandBufferAllocateInfo ai = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, NULL, pool,
        VK_COMMAND_BUFFER_LEVEL_PRIMARY, 1};
    VkCommandBuffer c;
    must(vkAllocateCommandBuffers(dev, &ai, &c), "vkAllocateCommandBuffers");
    VkCommandBufferBeginInfo bi = {VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    must(vkBeginCommandBuffer(c, &bi), "vkBeginCommandBuffer");
    return c;
}

static void finish(VkCommandBuffer c) {
    VkMemoryBarrier seen = {VK_STRUCTURE_TYPE_MEMORY_BARRIER, .srcAccessMask = VK_ACCESS_MEMORY_WRITE_BIT,
        .dstAccessMask = VK_ACCESS_HOST_READ_BIT};
    vkCmdPipelineBarrier(c, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &seen, 0, NULL, 0, NULL);
    must(vkEndCommandBuffer(c), "vkEndCommandBuffer");
    VkSubmitInfo si = {VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &c};
    must(vkQueueSubmit(queue, 1, &si, VK_NULL_HANDLE), "vkQueueSubmit");
    must(vkQueueWaitIdle(queue), "vkQueueWaitIdle");
}

// Runs `code` over `items`. Binding 0 is `in` or `scene`, binding 1 is `out`.
static void run(const uint32_t *code, size_t size, Buffer *in, VkAccelerationStructureKHR *scene, Buffer *out,
        uint32_t items, uint32_t which) {
    VkShaderModuleCreateInfo mi = {VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = size, .pCode = code};
    VkShaderModule module;
    must(vkCreateShaderModule(dev, &mi, NULL, &module), "vkCreateShaderModule");
    VkDescriptorType first = scene ? VK_DESCRIPTOR_TYPE_ACCELERATION_STRUCTURE_KHR : VK_DESCRIPTOR_TYPE_STORAGE_BUFFER;
    VkDescriptorSetLayoutBinding slots[] = {{0, first, 1, VK_SHADER_STAGE_COMPUTE_BIT},
        {1, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1, VK_SHADER_STAGE_COMPUTE_BIT}};
    VkDescriptorSetLayoutCreateInfo li = {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
        .bindingCount = 2, .pBindings = slots};
    VkDescriptorSetLayout layout;
    must(vkCreateDescriptorSetLayout(dev, &li, NULL, &layout), "vkCreateDescriptorSetLayout");
    VkPushConstantRange push = {VK_SHADER_STAGE_COMPUTE_BIT, 0, 4};
    VkPipelineLayoutCreateInfo pli = {VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, .setLayoutCount = 1,
        .pSetLayouts = &layout, .pushConstantRangeCount = 1, .pPushConstantRanges = &push};
    VkPipelineLayout pl;
    must(vkCreatePipelineLayout(dev, &pli, NULL, &pl), "vkCreatePipelineLayout");
    VkComputePipelineCreateInfo ci = {VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, .layout = pl,
        .stage = {VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_COMPUTE_BIT,
            .module = module, .pName = "main"}};
    VkPipeline pipeline;
    must(vkCreateComputePipelines(dev, VK_NULL_HANDLE, 1, &ci, NULL, &pipeline), "vkCreateComputePipelines");
    VkDescriptorPoolSize sizes[] = {{first, 1}, {VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1}};
    VkDescriptorPoolCreateInfo di = {VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, .maxSets = 1,
        .poolSizeCount = 2, .pPoolSizes = sizes};
    VkDescriptorPool sets;
    must(vkCreateDescriptorPool(dev, &di, NULL, &sets), "vkCreateDescriptorPool");
    VkDescriptorSetAllocateInfo sa = {VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, NULL, sets, 1, &layout};
    VkDescriptorSet set;
    must(vkAllocateDescriptorSets(dev, &sa, &set), "vkAllocateDescriptorSets");
    VkDescriptorBufferInfo ib = {in ? in->buffer : VK_NULL_HANDLE, 0, VK_WHOLE_SIZE}, ob = {out->buffer, 0, VK_WHOLE_SIZE};
    VkWriteDescriptorSetAccelerationStructureKHR sw = {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET_ACCELERATION_STRUCTURE_KHR,
        .accelerationStructureCount = 1, .pAccelerationStructures = scene};
    VkWriteDescriptorSet writes[] = {
        {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, scene ? &sw : NULL, set, 0, 0, 1, first, NULL, scene ? NULL : &ib},
        {VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, NULL, set, 1, 0, 1, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, NULL, &ob}};
    vkUpdateDescriptorSets(dev, 2, writes, 0, NULL);
    VkCommandBuffer c = begin();
    vkCmdBindPipeline(c, VK_PIPELINE_BIND_POINT_COMPUTE, pipeline);
    vkCmdBindDescriptorSets(c, VK_PIPELINE_BIND_POINT_COMPUTE, pl, 0, 1, &set, 0, NULL);
    vkCmdPushConstants(c, pl, VK_SHADER_STAGE_COMPUTE_BIT, 0, 4, &which);
    vkCmdDispatch(c, items / 256, 1, 1);
    finish(c);
}

static void table(const char *in, const char *dir) {
    open_card(0);
    Buffer x = buffer(COUNT * 4, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT), y = buffer(COUNT * 4, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT);
    FILE *f = fopen(in, "rb");
    if (!f || fread(x.map, 4, COUNT, f) != COUNT) { fprintf(stderr, "cannot read %s\n", in); exit(1); }
    fclose(f);
    const char *names[] = {"sin", "dot", "hash", "fused"};
    for (uint32_t which = 0; which < 4; which++) {
        run(table_spv, sizeof table_spv, &x, NULL, &y, COUNT, which);
        char path[4096];
        snprintf(path, sizeof path, "%s/%s.f32", dir, names[which]);
        f = fopen(path, "wb");
        if (!f || fwrite(y.map, 4, COUNT, f) != COUNT || fclose(f)) { fprintf(stderr, "cannot write %s\n", path); exit(1); }
    }
    printf("{\"answers\":%u}\n", COUNT * 4);
}

#define LOAD(name) PFN_##name name = (PFN_##name)vkGetDeviceProcAddr(dev, #name)

static VkAccelerationStructureKHR build(VkAccelerationStructureTypeKHR type, VkAccelerationStructureGeometryKHR *geometry,
        VkDeviceAddress *address) {
    LOAD(vkGetAccelerationStructureBuildSizesKHR);
    LOAD(vkCreateAccelerationStructureKHR);
    LOAD(vkCmdBuildAccelerationStructuresKHR);
    LOAD(vkGetAccelerationStructureDeviceAddressKHR);
    VkAccelerationStructureBuildGeometryInfoKHR info = {VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_GEOMETRY_INFO_KHR,
        .type = type, .flags = VK_BUILD_ACCELERATION_STRUCTURE_PREFER_FAST_TRACE_BIT_KHR, .geometryCount = 1, .pGeometries = geometry};
    VkAccelerationStructureBuildSizesInfoKHR size = {VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_SIZES_INFO_KHR};
    uint32_t one = 1;
    vkGetAccelerationStructureBuildSizesKHR(dev, VK_ACCELERATION_STRUCTURE_BUILD_TYPE_DEVICE_KHR, &info, &one, &size);
    Buffer store = buffer(size.accelerationStructureSize,
        VK_BUFFER_USAGE_ACCELERATION_STRUCTURE_STORAGE_BIT_KHR | VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT);
    Buffer scratch = buffer(size.buildScratchSize + 256, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT | VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT);
    VkAccelerationStructureCreateInfoKHR ci = {VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_CREATE_INFO_KHR,
        .buffer = store.buffer, .size = size.accelerationStructureSize, .type = type};
    VkAccelerationStructureKHR made;
    must(vkCreateAccelerationStructureKHR(dev, &ci, NULL, &made), "vkCreateAccelerationStructureKHR");
    info.dstAccelerationStructure = made;
    info.scratchData.deviceAddress = (scratch.address + 255) & ~(VkDeviceAddress)255;
    VkAccelerationStructureBuildRangeInfoKHR range = {1};
    const VkAccelerationStructureBuildRangeInfoKHR *ranges = &range;
    VkCommandBuffer c = begin();
    vkCmdBuildAccelerationStructuresKHR(c, 1, &info, &ranges);
    finish(c);
    VkAccelerationStructureDeviceAddressInfoKHR ai = {VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_DEVICE_ADDRESS_INFO_KHR,
        .accelerationStructure = made};
    *address = vkGetAccelerationStructureDeviceAddressKHR(dev, &ai);
    return made;
}

static void ray(void) {
    if (!has_rays()) { printf("{\"rays\":0,\"wrong\":0}\n"); return; }
    open_card(1);
    VkBufferUsageFlags input = VK_BUFFER_USAGE_ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_BIT_KHR | VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT;
    const float corners[] = {0, 0, 0, 1, 0, 0, 0, 1, 0};
    Buffer points = buffer(sizeof corners, input);
    memcpy(points.map, corners, sizeof corners);
    VkDeviceAddress address;
    VkAccelerationStructureGeometryKHR triangle = {VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_KHR,
        .geometryType = VK_GEOMETRY_TYPE_TRIANGLES_KHR, .flags = VK_GEOMETRY_OPAQUE_BIT_KHR,
        .geometry.triangles = {VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_TRIANGLES_DATA_KHR,
            .vertexFormat = VK_FORMAT_R32G32B32_SFLOAT, .vertexData.deviceAddress = points.address,
            .vertexStride = 12, .maxVertex = 2, .indexType = VK_INDEX_TYPE_NONE_KHR}};
    build(VK_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL_KHR, &triangle, &address);
    VkAccelerationStructureInstanceKHR placed = {.transform = {{{1, 0, 0, 0}, {0, 1, 0, 0}, {0, 0, 1, 0}}},
        .mask = 0xFF, .accelerationStructureReference = address};
    Buffer instance = buffer(sizeof placed, input);
    memcpy(instance.map, &placed, sizeof placed);
    VkAccelerationStructureGeometryKHR instances = {VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_KHR,
        .geometryType = VK_GEOMETRY_TYPE_INSTANCES_KHR,
        .geometry.instances = {VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_INSTANCES_DATA_KHR,
            .data.deviceAddress = instance.address}};
    VkAccelerationStructureKHR scene = build(VK_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL_KHR, &instances, &address);
    Buffer out = buffer(RAYS * 4, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT);
    run(ray_spv, sizeof ray_spv, NULL, &scene, &out, RAYS, 0);
    uint32_t wrong = 0;
    for (uint32_t i = 0; i < RAYS; i++) {
        float x = (i % 256 + 0.3f) / 256, y = (i / 256 + 0.4f) / 256, t = ((float *)out.map)[i];
        float want = x + y < 1 ? 1 : -1;
        wrong += !(t > want - 1e-4f && t < want + 1e-4f);
    }
    printf("{\"rays\":%u,\"wrong\":%u}\n", RAYS, wrong);
}

int main(int argc, char **argv) {
    const char *mode = argc > 1 ? argv[1] : "";
    find_card();
    if (!strcmp(mode, "about")) about();
    else if (!strcmp(mode, "ray")) ray();
    else if (!strcmp(mode, "table") && argc == 4) table(argv[2], argv[3]);
    else { fprintf(stderr, "card about | table IN OUTDIR | ray\n"); return 2; }
    return 0;
}
