/* E1 synthetic periodic MPI-IO benchmark with per-call ground truth.
 *
 * Every rank: B times { sleep C s; barrier; K x MPI_File_write_at(S bytes) }.
 * Each call's wall-clock [start, end] (epoch, CLOCK_REALTIME, same clock as the
 * proxy trace) is gathered on rank 0 and printed as
 *   GT_CALL <rank> <burst> <call> <t_start> <t_end> <bytes>
 * Offsets repeat every burst (overwrite), so the file stays K*nranks*S bytes.
 *
 * Usage: e1_burst FILE BURSTS COMPUTE_S CALLS BYTES
 */
#include <mpi.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static double now(void)
{
	struct timespec ts;
	clock_gettime(CLOCK_REALTIME, &ts);
	return ts.tv_sec + ts.tv_nsec * 1e-9;
}

int main(int argc, char **argv)
{
	MPI_Init(&argc, &argv);
	int rank, size;
	MPI_Comm_rank(MPI_COMM_WORLD, &rank);
	MPI_Comm_size(MPI_COMM_WORLD, &size);
	if (argc != 6) {
		if (!rank)
			fprintf(stderr, "usage: %s FILE BURSTS COMPUTE_S CALLS BYTES\n", argv[0]);
		MPI_Abort(MPI_COMM_WORLD, 1);
	}
	const char *path = argv[1];
	int bursts = atoi(argv[2]), calls = atoi(argv[4]);
	double compute = atof(argv[3]);
	long long bytes = atoll(argv[5]);

	char *buf = malloc(bytes);
	memset(buf, rank + 1, bytes);
	int n = bursts * calls;
	double *rec = malloc(2 * n * sizeof(double));

	MPI_File fh;
	MPI_File_open(MPI_COMM_WORLD, path, MPI_MODE_CREATE | MPI_MODE_WRONLY, MPI_INFO_NULL, &fh);
	if (!rank)
		printf("GT_RUN start %.6f ranks %d bursts %d compute %.3f calls %d bytes %lld\n",
		       now(), size, bursts, compute, calls, bytes);
	for (int b = 0; b < bursts; b++) {
		struct timespec s = {(time_t)compute, (long)((compute - (time_t)compute) * 1e9)};
		nanosleep(&s, NULL);
		MPI_Barrier(MPI_COMM_WORLD);
		for (int c = 0; c < calls; c++) {
			MPI_Offset off = ((MPI_Offset)c * size + rank) * bytes;
			double t0 = now();
			MPI_File_write_at(fh, off, buf, (int)bytes, MPI_BYTE, MPI_STATUS_IGNORE);
			rec[2 * (b * calls + c)] = t0;
			rec[2 * (b * calls + c) + 1] = now();
		}
	}
	/* trailing compute phase so the last burst's samples land before shutdown */
	struct timespec s = {(time_t)compute, 0};
	nanosleep(&s, NULL);
	MPI_File_close(&fh);

	double *all = rank ? NULL : malloc(2 * n * size * sizeof(double));
	MPI_Gather(rec, 2 * n, MPI_DOUBLE, all, 2 * n, MPI_DOUBLE, 0, MPI_COMM_WORLD);
	if (!rank) {
		for (int r = 0; r < size; r++)
			for (int i = 0; i < n; i++)
				printf("GT_CALL %d %d %d %.6f %.6f %lld\n", r, i / calls, i % calls,
				       all[2 * (r * n + i)], all[2 * (r * n + i) + 1], bytes);
		printf("GT_RUN end %.6f\n", now());
	}
	MPI_Finalize();
	return 0;
}
