/* Stand-in "game": keeps gold and hp (int), energy (float), shield (double)
 * and scrap (int XOR-encoded with a per-object key, like Infested Planet's BP)
 * on the heap, plus coins and wood (doubles in their own blocks, read through one
 * shared function like GameMaker games read every variable, and coins also directly),
 * plus gems and ore (doubles at the end of a chain from a static pointer: world -> room -> stats,
 * only ever read and written through shared functions, so only pointer paths find it again),
 * and changes them on commands (earn N, spend N, hit N, gain X, shield X, scrap N,
 * plus food (a 16-bit short, which Ferret doesn't search for) with a float copy of it for the HUD,
 * refreshed every tick (a search can only end on that copy, which Ferret must reject),
 * plus crystals (an int in the base object, which the code reads from a static pointer, like
 * Particle Fleet's gems),
 * coins N, wood N, mana N (guarded by a check copy, +1 a second by itself), tribute N (the
 * player's clan's, paid by the routine that pays every clan), silver N, bronze N, purse 0|1, gems N, ore N, eat N, crystals N, show, respawn, newroom, newmap) dropped into a
 * command file, so it can be driven the same way natively, under Proton and inside the Steam
 * runtime. "respawn" moves the player to a new object and frees the old one,
 * like a new mission; "newroom" does the same with the room and its stats. "newmap" moves the
 * player and the base to new objects and keeps the old ones (garbage a collector hasn't freed
 * yet: they stay readable and look alive).
 * Plus a Unity (Mono) style inventory, laid out like Valheim's: managed objects (a two-pointer
 * header), UTF-16 strings and arrays, reached only from objects allocated at run time:
 * "Inventory" -> list -> array of items -> item -> its info -> "$item_logs", the stack count an
 * int in each item. "logs N" adds to the first logs stack, "stack N" adds a logs stack, "stone N"
 * a stone stack, "chest N" logs in a chest (an inventory named "$piece_chest"), "die" moves the
 * stacks into a new "Inventory" (the player object points at it) and keeps the old, emptied one
 * (garbage). A label object also
 * holds a string "Inventory" (a root that leads nowhere).
 * "tokens N" adds tokens (an int), and a HUD counter (another block) slides toward them 3 a
 * tick, like SuperTux's coin display: a test value written to the counter is still on its way
 * back when Ferret looks, and passed for the real one.
 * "hurt N" works like Brotato's health: hp is capped at 100 first, then N comes off, and a copy in
 * the run's data (another block) is written right after, so both change at once and the real one
 * doesn't carry on from a test value.
 * "power N" (1 to 4) starts one of four powers kept side by side in one block, like From Dust's:
 * a slot each with an id, how long it runs, how long it has run and its index. One routine ticks
 * whichever runs (30 s), so a power's timer is found again through code the others share: the
 * index tells them apart. The log line ends with each one's time run, and the first one says
 * where they are.
 * Usage: target <command file> <log file> [window|launcher]. Built for Linux and Windows; on
 * Windows, "window" opens a window showing gold, for capture tests (it draws from the log file,
 * never reading the game's memory, so the code touching gold stays the same); "launcher" also
 * opens a larger window without numbers before it, as a game's launcher would. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#ifdef _WIN32
#include <windows.h>
#define sleep_ms(ms) Sleep(ms)
#else
#include <dlfcn.h>
#include <unistd.h>
#define sleep_ms(ms) usleep((ms) * 1000)
#endif

static const char player_type[] = "player";

struct player {
    const char *type;
    int hp;
    int gold;
    float energy;
    double shield;
    int scrap_enc;
    int scrap_key;
};

struct stats {
    const char *type;
    double seen[3];
    double gems;
    double ore;
};

struct room {
    const char *type;
    char name[48];
    struct stats *stats;
};

struct world {
    const char *type;
    int ticks;
    struct room *room;
};

static struct world *world;

static const char base_type[] = "base";

struct base {
    const char *type;
    int level;
    int crystals;
};

static struct base *base;

/* The tokens (a block of their own) and the HUD's counter of them, in a HUD object. */
struct hud {
    const char *type;
    int icon;
    int shown;
    float fade;
};

static volatile int *tokens, *shown_tokens;

struct power {
    int id;
    float duration;
    float elapsed;
    int index;
    int running;
};

struct powers {
    const char *type;
    int count;
    struct power slot[4];
};

static struct powers *powers;

/* A nitrous tank (a float, 100 when full): "boost" burns 20 of it within a second and "refill N"
 * adds N. It never moves by itself, and no number shows it: found only by saying whether it
 * went down, up or stayed (No Number?'s Went Down / Went Up / Same). */
/* Money in the bank: one of the program's own statics, used directly ("bank N" adds N), as
 * Need for Speed Underground keeps its money. No pointer leads to it and its code addresses it
 * by itself, so Ferret saves the place in the program. */
static int bank = 4242;
static float *nitro;
static int nitro_burning;

/* The one routine for every power, as in From Dust. */
__attribute__((noinline, noipa)) static void tick_power(struct power *pw)
{
    pw->elapsed += 0.1f;
    if (pw->elapsed >= pw->duration) {
        pw->elapsed = 0;
        pw->running = 0;
    }
}

static struct base *new_base(int crystals)
{
    struct base *b = malloc(sizeof *b);

    b->type = base_type;
    b->level = 1;
    b->crystals = crystals;
    return b;
}

static int scrap(const struct player *p)
{
    return p->scrap_enc ^ p->scrap_key;
}

static void add_scrap(struct player *p, int n)
{
    p->scrap_enc = (scrap(p) + n) ^ p->scrap_key;
}

static struct player *spawn(void)
{
    struct player *p = malloc(sizeof *p);

    p->type = player_type;
    p->hp = 100;
    p->gold = 1000;
    p->energy = 1.5f;
    p->shield = 250.25;
    p->scrap_key = (rand() << 16 ^ rand()) | 1;
    p->scrap_enc = 50 ^ p->scrap_key;
    return p;
}

/* One function reads every number, so its code touches many addresses. */
__attribute__((noinline, noipa)) static double read_real(const double *v)
{
    return *v;
}

/* Read by one function too, but bronze only while the purse is open (`purse 1`): saved while
 * it is shut, silver's code pattern looks like its own; after a restart with the purse open
 * the same instruction reads both (Minecraft Dungeons' "get a currency" routine). */
__attribute__((noinline, noipa)) static int read_coin(const int *v)
{
    return *v;
}

/* A number with a check copy, as Northgard keeps its resources: mana (a double) and, further on
 * in the same block, an int holding (int)mana ^ MANA_KEY. Every change goes through set_mana,
 * which compares the two first and, when they don't fit, adds the difference back: a number
 * written into mana alone turns back into the old one plus the change. It grows by 1 a second. */
#define MANA_KEY 0x0fe3ab57
struct well {
    double mana;
    int other[21];
    int mana_check;
};

static struct well *well;

__attribute__((noinline, noipa)) static void set_mana(struct well *w, double change)
{
    double v = w->mana + change;
    int kept = w->mana_check ^ MANA_KEY;
    if ((int)w->mana != kept)
        v += kept - (int)w->mana;
    w->mana = v;
    w->mana_check = (int)v ^ MANA_KEY;
}

/* Clans, as an RTS keeps its players (Northgard's six): one routine pays every clan's income
 * each tick, so the code touching the player's tribute also touches the others'. Each clan
 * carries an id, the only thing that tells them apart; the player's is clans[0]. */
struct clan {
    const void *type;
    long spare;
    int uid;
    int flags;
    double other[2];
    double tribute;
};

static const char clan_type[] = "Clan";
static struct clan *clans[4];

__attribute__((noinline, noipa)) static void pay_clan(struct clan *c, double n)
{
    c->tribute += n;
}

__attribute__((noinline, noipa)) static void write_real(double *v, double x)
{
    *v = x;
}

static struct room *new_room(double gems, double ore)
{
    struct room *r = malloc(sizeof *r);

    r->type = "room";
    strcpy(r->name, "cave");
    r->stats = malloc(sizeof *r->stats);
    r->stats->type = "stats";
    write_real(&r->stats->gems, gems);
    write_real(&r->stats->ore, ore);
    return r;
}

/* Managed objects: a type pointer and a lock word first. */
struct header {
    void *vtable;
    void *sync;
};

struct string {
    struct header h;
    int32_t length;
    uint16_t chars[];
};

struct array {
    struct header h;
    void *bounds;
    uintptr_t length;
    void *items[];
};

struct item_info {
    struct header h;
    struct string *name;
    struct string *description;
    int max_stack;
};

struct item {
    struct header h;
    struct item_info *info;
    void *drop_prefab;
    struct string *crafter;
    void *custom;
    int stack;
    float durability;
};

struct item_list {
    struct header h;
    struct array *items;
    int size;
    int version;
};

struct inventory {
    struct header h;
    struct string *name;
    void *background;
    struct item_list *list;
    int width, height;
};

struct humanoid {
    struct header h;
    struct string *name;
    struct inventory *inventory;
    float health;
};

struct label {
    struct header h;
    struct string *text;
    int font_size;
};

/* Type objects live in the managed heap too. */
static void *new_type(void)
{
    return calloc(1, 64);
}

static void *string_type, *array_type, *info_type, *item_type, *list_type, *inventory_type, *label_type, *humanoid_type;

static struct string *new_string(const char *text)
{
    size_t n = strlen(text), i;
    struct string *s = calloc(1, sizeof *s + 2 * n + 2);

    s->h.vtable = string_type;
    s->length = (int32_t)n;
    for (i = 0; i < n; i++)
        s->chars[i] = (uint16_t)text[i];
    return s;
}

static struct item_info *logs_info, *stone_info;

static struct item_info *new_info(const char *name, const char *description)
{
    struct item_info *t = calloc(1, sizeof *t);

    t->h.vtable = info_type;
    t->name = new_string(name);
    t->description = new_string(description);
    t->max_stack = 50;
    return t;
}

static struct inventory *new_inventory(const char *name)
{
    struct inventory *inv = calloc(1, sizeof *inv);

    inv->h.vtable = inventory_type;
    inv->name = new_string(name);
    inv->list = calloc(1, sizeof *inv->list);
    inv->list->h.vtable = list_type;
    inv->list->items = calloc(1, sizeof *inv->list->items + 32 * sizeof(void *));
    inv->list->items->h.vtable = array_type;
    inv->list->items->length = 32;
    inv->width = 8;
    inv->height = 4;
    return inv;
}

static void add_stack(struct inventory *inv, struct item_info *info, int n)
{
    struct item *it = calloc(1, sizeof *it);

    it->h.vtable = item_type;
    it->info = info;
    it->crafter = new_string("");
    it->stack = n;
    it->durability = 100;
    inv->list->items->items[inv->list->size++] = it;
}

static struct item *first_stack(const struct inventory *inv, const struct item_info *info)
{
    int i;

    for (i = 0; i < inv->list->size; i++) {
        struct item *it = inv->list->items->items[i];
        if (it->info == info)
            return it;
    }
    return NULL;
}

static void print_stacks(FILE *f, const char *what, const struct inventory *inv, const struct item_info *info)
{
    int i, any = 0;

    fprintf(f, " %s=", what);
    for (i = 0; i < inv->list->size; i++) {
        const struct item *it = inv->list->items->items[i];
        if (it->info == info)
            fprintf(f, "%s%d", any++ ? "," : "", it->stack);
    }
    if (!any)
        fprintf(f, "-");
}

/* Food and a neighbour, so the pair doesn't read as an int holding food. */
static struct {
    short food;
    short thirst;
} needs = { 500, 999 };

static void report(const char *log, const struct player *p, const double *coins, const double *wood, const struct inventory *inv,
                   const struct inventory *chest)
{
    FILE *f = fopen(log, "a");

    if (f) {
        fprintf(f, "gold=%d hp=%d energy=%.2f shield=%.2f scrap=%d coins=%.0f wood=%.0f gems=%.0f ore=%.0f food=%d crystals=%d mana=%.0f tribute=%.0f",
                p->gold, p->hp, p->energy, p->shield, scrap(p), *coins, *wood, read_real(&world->room->stats->gems),
                read_real(&world->room->stats->ore), needs.food, base->crystals, well->mana, clans[0]->tribute);
        print_stacks(f, "logs", inv, logs_info);
        print_stacks(f, "stone", inv, stone_info);
        print_stacks(f, "chestlogs", chest, logs_info);
        fprintf(f, " nitro=%.1f nitro_at=%p", *nitro, (void *)nitro);
        fprintf(f, " bank=%d bank_at=%p", bank, (void *)&bank);
        fprintf(f, " tokens=%d shown=%d powers=%.1f,%.1f,%.1f,%.1f\n", *tokens, *shown_tokens, powers->slot[0].elapsed,
                powers->slot[1].elapsed, powers->slot[2].elapsed, powers->slot[3].elapsed);
        fclose(f);
    }
}

#ifdef _WIN32
static const char *window_log;

/* The last gold= in the log, drawn large: what a game's HUD shows. */
static LRESULT CALLBACK window_proc(HWND w, UINT msg, WPARAM wp, LPARAM lp)
{
    if (msg == WM_PAINT) {
        PAINTSTRUCT ps;
        HDC dc = BeginPaint(w, &ps);
        RECT r;
        char line[512] = "", last[512] = "", text[64] = "GOLD ?";
        FILE *f = fopen(window_log, "r");
        HFONT font = CreateFontA(72, 0, 0, 0, FW_BOLD, 0, 0, 0, ANSI_CHARSET, 0, 0, ANTIALIASED_QUALITY, 0, "Arial");
        const char *g;

        if (f) {
            while (fgets(line, sizeof line, f))
                if (strstr(line, "gold="))
                    strcpy(last, line);
            fclose(f);
        }
        if ((g = strstr(last, "gold=")) != NULL)
            snprintf(text, sizeof text, "GOLD %d", atoi(g + 5));
        GetClientRect(w, &r);
        FillRect(dc, &r, (HBRUSH)GetStockObject(BLACK_BRUSH));
        SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, RGB(255, 210, 60));
        DrawTextA(dc, text, -1, &r, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        DeleteObject(font);
        EndPaint(w, &ps);
        return 0;
    }
    if (msg == WM_TIMER) {
        InvalidateRect(w, NULL, FALSE);
        return 0;
    }
    if (msg == WM_DESTROY)
        ExitProcess(0);
    return DefWindowProcA(w, msg, wp, lp);
}

/* The launcher: a plain grey window, larger than the game's. */
static LRESULT CALLBACK launcher_proc(HWND w, UINT msg, WPARAM wp, LPARAM lp)
{
    if (msg == WM_PAINT) {
        PAINTSTRUCT ps;
        HDC dc = BeginPaint(w, &ps);
        RECT r;

        GetClientRect(w, &r);
        FillRect(dc, &r, (HBRUSH)GetStockObject(GRAY_BRUSH));
        EndPaint(w, &ps);
        return 0;
    }
    return DefWindowProcA(w, msg, wp, lp);
}

static DWORD WINAPI window_thread(LPVOID launcher)
{
    WNDCLASSA wc = { 0 };
    HWND w;
    MSG m;

    wc.hInstance = GetModuleHandleA(NULL);
    wc.hCursor = LoadCursor(NULL, IDC_ARROW);
    if (launcher) {
        wc.lpfnWndProc = launcher_proc;
        wc.lpszClassName = "FerretStandInLauncher";
        RegisterClassA(&wc);
        CreateWindowA("FerretStandInLauncher", "Ferret stand-in launcher", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 60, 60, 900, 500, NULL,
                      NULL, wc.hInstance, NULL);
    }
    wc.lpfnWndProc = window_proc;
    wc.lpszClassName = "FerretStandIn";
    RegisterClassA(&wc);
    w = CreateWindowA("FerretStandIn", "Ferret stand-in", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 100, 100, 640, 280, NULL, NULL,
                      wc.hInstance, NULL);
    SetTimer(w, 1, 200, NULL);
    while (GetMessageA(&m, NULL, 0, 0) > 0) {
        TranslateMessage(&m);
        DispatchMessageA(&m);
    }
    return 0;
}
#endif

int main(int argc, char **argv)
{
    char *padding = malloc(123456);
    struct player *p = spawn();
    double *coins = malloc(sizeof *coins);
    double *wood = malloc(sizeof *wood);
    int *silver = malloc(64), *bronze = malloc(64), purse = 0;
    volatile unsigned purse_total = 0;
    volatile float *hud_food = malloc(sizeof *hud_food);
    volatile int *run_hp = calloc(16, sizeof *run_hp);
    struct player *old;
    struct inventory *inv, *chest;
    struct label *label;
    struct humanoid *hero;
    struct item *it;
    volatile int richest = 0;
    volatile float most_energy = 0;
    volatile double most_shield = 0;
    volatile int most_scrap = 0;
    volatile int most_crystals = 0;
    volatile double most_coins = 0, total = 0;
    float x;
    char line[64];
    FILE *f;
    int n;

    if (argc < 3)
        return 1;
    srand((unsigned)time(NULL));
    padding[0] = 1;
    *coins = 30;
    *wood = 12;
    well = calloc(1, sizeof *well);
    well->mana = 3210;
    well->mana_check = 3210 ^ MANA_KEY;
    /* The player's clan is made last and has the lowest id, as in Northgard. */
    for (n = 3; n >= 0; n--) {
        clans[n] = calloc(1, sizeof **clans);
        clans[n]->type = clan_type;
        clans[n]->uid = 4 + 30 * n;
        clans[n]->tribute = 7650 + 111 * n;
    }
    *silver = 640;
    *bronze = 15;
    tokens = malloc(4 * sizeof *tokens);
    {
        struct hud *h = calloc(1, sizeof *h);

        h->type = "hud";
        h->icon = 7;
        h->fade = 0.5f;
        shown_tokens = &h->shown;
    }
    *tokens = *shown_tokens = 140;
    nitro = malloc(sizeof *nitro);
    *nitro = 100;
    powers = calloc(1, sizeof *powers);
    powers->type = "powers";
    powers->count = 4;
    for (n = 0; n < 4; n++) {
        powers->slot[n].id = 0x4500448 + 0x80400 * n;
        powers->slot[n].duration = 30;
        powers->slot[n].index = (n + 1) % 4;
    }
    f = fopen(argv[2], "a");
    if (f) {
        fprintf(f, "powers at %p, %p, %p, %p\n", (void *)&powers->slot[0].elapsed, (void *)&powers->slot[1].elapsed,
                (void *)&powers->slot[2].elapsed, (void *)&powers->slot[3].elapsed);
        fclose(f);
    }
    world = malloc(sizeof *world);
    world->type = "world";
    world->room = new_room(77, 40);
    base = new_base(300);
    string_type = new_type();
    array_type = new_type();
    info_type = new_type();
    item_type = new_type();
    list_type = new_type();
    inventory_type = new_type();
    label_type = new_type();
    humanoid_type = new_type();
    logs_info = new_info("$item_logs", "$item_logs_description");
    stone_info = new_info("$item_stone", "$item_stone_description");
    label = calloc(1, sizeof *label);
    label->h.vtable = label_type;
    label->text = new_string("Inventory");
    label->font_size = 14;
    inv = new_inventory("Inventory");
    add_stack(inv, stone_info, 9);
    add_stack(inv, logs_info, 33);
    hero = calloc(1, sizeof *hero);
    hero->h.vtable = humanoid_type;
    hero->name = new_string("Player");
    hero->inventory = inv;
    hero->health = 25;
    chest = new_inventory("$piece_chest");
    chest->width = 5;
    chest->height = 2;
    add_stack(chest, logs_info, 50);
    run_hp[3] = p->hp;
    report(argv[2], p, coins, wood, inv, chest);
#ifdef _WIN32
    if (argc > 3 && (strcmp(argv[3], "window") == 0 || strcmp(argv[3], "launcher") == 0)) {
        window_log = argv[2];
        CreateThread(NULL, 0, window_thread, strcmp(argv[3], "launcher") == 0 ? (LPVOID)1 : NULL, 0, NULL);
    }
#endif
    for (;;) {
        sleep_ms(100);
        *hud_food = needs.food;
        if (*shown_tokens != *tokens)
            *shown_tokens += *tokens > *shown_tokens ? (*tokens - *shown_tokens < 3 ? *tokens - *shown_tokens : 3)
                                                     : (*shown_tokens - *tokens < 3 ? *tokens - *shown_tokens : -3);
        if (p->gold > richest)
            richest = p->gold;
        if (p->energy > most_energy)
            most_energy = p->energy;
        if (p->shield > most_shield)
            most_shield = p->shield;
        if (base->crystals > most_crystals)
            most_crystals = base->crystals;
        if (scrap(p) > most_scrap)
            most_scrap = scrap(p);
        total = read_real(coins) + read_real(wood) + read_real(&world->room->stats->gems);
        purse_total += (unsigned)((purse ? read_coin(bronze) : 0) + read_coin(silver));
        world->ticks++;
        if (world->ticks % 10 == 0)
            set_mana(well, 1);
        for (n = 0; n < 4; n++)
            pay_clan(clans[n], n);
        for (n = 0; n < 4; n++)
            if (powers->slot[n].running)
                tick_power(&powers->slot[n]);
        if (nitro_burning > 0) {
            *nitro = *nitro > 20.0f / 5 ? *nitro - 20.0f / 5 : 0;
            nitro_burning--;
        }
        if (*coins > most_coins)
            most_coins = *coins;
        f = fopen(argv[1], "r");
        if (!f)
            continue;
        if (!fgets(line, sizeof line, f))
            line[0] = 0;
        fclose(f);
        remove(argv[1]);
        if (sscanf(line, "earn %d", &n) == 1)
            p->gold += n;
        else if (sscanf(line, "spend %d", &n) == 1)
            p->gold -= n;
        else if (sscanf(line, "hit %d", &n) == 1)
            p->hp -= n;
        else if (sscanf(line, "hurt %d", &n) == 1) {
            p->hp = (p->hp > 100 ? 100 : p->hp) - n;
            __asm__ volatile("" ::: "memory");
            run_hp[3] = p->hp;
        }
        else if (sscanf(line, "gain %f", &x) == 1)
            p->energy += x;
        else if (sscanf(line, "shield %f", &x) == 1)
            p->shield += x;
        else if (sscanf(line, "scrap %d", &n) == 1)
            add_scrap(p, n);
        else if (sscanf(line, "coins %d", &n) == 1)
            *coins += n;
        else if (sscanf(line, "power %d", &n) == 1 && n >= 1 && n <= 4) {
            powers->slot[n - 1].running = 1;
            powers->slot[n - 1].elapsed = 0;
        } else if (!strncmp(line, "boost", 5))
            nitro_burning = 5;
        else if (sscanf(line, "bank %d", &n) == 1)
            bank += n;
        else if (sscanf(line, "refill %f", &x) == 1)
            *nitro = *nitro + x > 100 ? 100 : *nitro + x;
        else if (sscanf(line, "tokens %d", &n) == 1)
            *tokens += n;
        else if (sscanf(line, "wood %d", &n) == 1)
            *wood += n;
        else if (sscanf(line, "silver %d", &n) == 1)
            *silver += n;
        else if (sscanf(line, "bronze %d", &n) == 1)
            *bronze += n;
        else if (sscanf(line, "purse %d", &n) == 1)
            purse = n;
        else if (sscanf(line, "mana %d", &n) == 1)
            set_mana(well, n);
        else if (sscanf(line, "tribute %d", &n) == 1)
            pay_clan(clans[0], n);
#ifndef _WIN32
        else if (strncmp(line, "anticheat ", 10) == 0) {
            /* Loads a library by that path, as a game starting its anti-cheat when going online. */
            line[strcspn(line, "\r\n")] = 0;
            dlopen(line + 10, RTLD_NOW);
        }
#endif
        else if (sscanf(line, "eat %d", &n) == 1)
            needs.food += n;
        else if (sscanf(line, "gems %d", &n) == 1)
            write_real(&world->room->stats->gems, read_real(&world->room->stats->gems) + n);
        else if (sscanf(line, "ore %d", &n) == 1)
            write_real(&world->room->stats->ore, read_real(&world->room->stats->ore) + n);
        else if (sscanf(line, "crystals %d", &n) == 1)
            base->crystals += n;
        else if (sscanf(line, "logs %d", &n) == 1) {
            if ((it = first_stack(inv, logs_info)))
                it->stack += n;
        } else if (sscanf(line, "stack %d", &n) == 1)
            add_stack(inv, logs_info, n);
        else if (sscanf(line, "stone %d", &n) == 1)
            add_stack(inv, stone_info, n);
        else if (sscanf(line, "chest %d", &n) == 1) {
            if ((it = first_stack(chest, logs_info)))
                it->stack += n;
        } else if (strncmp(line, "die", 3) == 0) {
            struct inventory *next = new_inventory("Inventory");
            int i;

            for (i = 0; i < inv->list->size; i++) {
                next->list->items->items[i] = inv->list->items->items[i];
                inv->list->items->items[i] = NULL;
            }
            next->list->size = inv->list->size;
            inv->list->size = 0;
            inv = next;
            hero->inventory = inv;
        }
        else if (strncmp(line, "newmap", 6) == 0) {
            struct player *q = spawn();

            q->gold = p->gold;
            p = q;
            base = new_base(base->crystals);
        } else if (strncmp(line, "newroom", 7) == 0) {
            struct room *r = world->room;

            padding = malloc(4096);
            world->room = new_room(read_real(&r->stats->gems), read_real(&r->stats->ore));
            free(r->stats);
            free(r);
        } else if (sscanf(line, "quit %d", &n) == 1)
            break;
        else if (strncmp(line, "respawn", 7) == 0) {
            old = p;
            padding = malloc(4096);
            p = spawn();
            free(old);
        }
        report(argv[2], p, coins, wood, inv, chest);
    }
    return 0;
}
