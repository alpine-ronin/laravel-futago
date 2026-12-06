import { Head, Link, router } from '@inertiajs/react';
import { useEffect, useRef, useState } from 'react';

type Organization = {
    id: number;
    name: string;
    phone: string | null;
    city: string | null;
    deleted_at: string | null;
};

type PageLink = { url: string | null; label: string; active: boolean };

type Props = {
    filters: { search: string | null; trashed: string | null };
    organizations: { data: Organization[]; links: PageLink[] };
};

export default function Index({ filters, organizations }: Props) {
    const [form, setForm] = useState({ search: filters.search ?? '', trashed: filters.trashed ?? '' });
    const firstRender = useRef(true);

    useEffect(() => {
        if (firstRender.current) {
            firstRender.current = false;
            return;
        }
        const timeout = setTimeout(() => {
            const query = Object.fromEntries(Object.entries(form).filter(([, value]) => value !== ''));
            router.get('/organizations', query, { preserveState: true });
        }, 150);
        return () => clearTimeout(timeout);
    }, [form]);

    return (
        <main>
            <Head title="Organizations" />
            <h1 className="mb-8 text-3xl font-bold">Organizations</h1>
            <div className="mb-6 flex items-center justify-between">
                <div className="mr-4 flex w-full max-w-md items-center gap-2">
                    <input
                        className="w-full rounded border px-4 py-2"
                        type="text"
                        name="search"
                        placeholder="Search…"
                        value={form.search}
                        onChange={(event) => setForm({ ...form, search: event.target.value })}
                    />
                    <label className="block whitespace-nowrap text-gray-700" htmlFor="trashed-filter">
                        Trashed:
                    </label>
                    <select
                        className="rounded border px-2 py-2"
                        aria-label="Trashed"
                        id="trashed-filter"
                        value={form.trashed}
                        onChange={(event) => setForm({ ...form, trashed: event.target.value })}
                    >
                        <option value="" />
                        <option value="with">With Trashed</option>
                        <option value="only">Only Trashed</option>
                    </select>
                    <button
                        type="button"
                        className="text-sm text-gray-500"
                        onClick={() => setForm({ search: '', trashed: '' })}
                    >
                        Reset
                    </button>
                </div>
                <Link className="btn-indigo" href="/organizations/create">
                    <span>Create</span>
                    <span className="hidden md:inline">&nbsp;Organization</span>
                </Link>
            </div>
            <div className="overflow-x-auto rounded-md bg-white shadow">
                <table className="w-full whitespace-nowrap">
                    <thead>
                        <tr className="text-left font-bold">
                            <th className="px-6 pt-6 pb-4">Name</th>
                            <th className="px-6 pt-6 pb-4">City</th>
                            <th className="px-6 pt-6 pb-4" colSpan={2}>
                                Phone
                            </th>
                        </tr>
                    </thead>
                    <tbody>
                        {organizations.data.map((organization) => (
                            <tr key={organization.id} className="focus-within:bg-gray-100 hover:bg-gray-100">
                                <td className="border-t">
                                    <Link
                                        className="flex items-center px-6 py-4 focus:text-indigo-500"
                                        href={`/organizations/${organization.id}/edit`}
                                    >
                                        {organization.name}
                                        {organization.deleted_at && (
                                            <svg
                                                aria-hidden="true"
                                                className="ml-2 h-3 w-3 shrink-0 fill-gray-400"
                                                viewBox="0 0 20 20"
                                            >
                                                <path d="M7 2h6l1 2h4v2H2V4h4l1-2zm-2 6h10l-1 10H6L5 8zm2 1v7h1V9H7zm4 0v7h1V9h-1z" />
                                            </svg>
                                        )}
                                    </Link>
                                </td>
                                <td className="border-t">
                                    <Link
                                        className="flex items-center px-6 py-4"
                                        href={`/organizations/${organization.id}/edit`}
                                        tabIndex={-1}
                                    >
                                        {organization.city}
                                    </Link>
                                </td>
                                <td className="border-t">
                                    <Link
                                        className="flex items-center px-6 py-4"
                                        href={`/organizations/${organization.id}/edit`}
                                        tabIndex={-1}
                                    >
                                        {organization.phone}
                                    </Link>
                                </td>
                                <td className="w-px border-t">
                                    <Link
                                        className="flex items-center px-4"
                                        href={`/organizations/${organization.id}/edit`}
                                        tabIndex={-1}
                                    >
                                        <svg
                                            aria-hidden="true"
                                            className="block h-6 w-6 fill-gray-400"
                                            viewBox="0 0 24 24"
                                        >
                                            <path d="m9 5 7 7-7 7 1.4 1.4L19 12l-8.6-8.4L9 5z" />
                                        </svg>
                                    </Link>
                                </td>
                            </tr>
                        ))}
                        {organizations.data.length === 0 && (
                            <tr>
                                <td className="border-t px-6 py-4" colSpan={4}>
                                    No organizations found.
                                </td>
                            </tr>
                        )}
                    </tbody>
                </table>
            </div>
            {organizations.links.length > 3 && (
                <nav className="mt-6 flex flex-wrap">
                    {organizations.links.map((link, index) =>
                        link.url === null ? (
                            <span
                                key={index}
                                className="mr-1 mb-1 rounded border px-4 py-3 text-sm text-gray-400"
                                dangerouslySetInnerHTML={{ __html: link.label }}
                            />
                        ) : (
                            <Link
                                key={index}
                                className={`mr-1 mb-1 rounded border px-4 py-3 text-sm ${link.active ? 'bg-white' : ''}`}
                                href={link.url}
                                dangerouslySetInnerHTML={{ __html: link.label }}
                            />
                        ),
                    )}
                </nav>
            )}
        </main>
    );
}
